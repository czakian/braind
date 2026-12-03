#!/usr/bin/env bash
# Installer contract tests for clients/codex/install.sh (item 33):
# staged install/uninstall per the item-21 canary stages (1 skills[+agent],
# 2 +SessionStart, 3 +Stop iff item 31 shipped it — it was dropped, so
# stage 3 must REFUSE), exact installer-owned identities only, digest-safe
# skill copies, original backup once, atomic hooks.json write, shell-quoted
# checkout paths, human-owned /hooks trust step. Everything runs against a
# scratch CODEX_HOME under mktemp; live ~/.codex is never a target.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
CODEX_DIR="$(cd "$HERE/../.." && pwd)"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d) || { echo "mktemp -d failed; refusing to continue" >&2; exit 1; }
[[ -n "$TMP" && -d "$TMP" ]] || { echo "empty scratch dir; refusing to continue" >&2; exit 1; }
trap 'rm -rf "$TMP"' EXIT
export HOME="$TMP/home"; mkdir -p "$HOME"
INSTALL="$CODEX_DIR/install.sh"
SKILLS="create-brain create-skill attach detach learn relearn forget discover scheme"

tree_sum(){ # stable hash of relative paths + file bytes under $1
  (cd "$1" 2>/dev/null && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum) | sha256sum | cut -d' ' -f1
}
has_cmd(){ python3 - "$1" "$2" <<'PY'
import json,sys
s=json.load(open(sys.argv[1])); needle=sys.argv[2]
found=[h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])]
print("yes" if any(needle in c for c in found) else "no")
PY
}
managed_count(){ python3 - "$1" "$2" <<'PY'
import json,os,shlex,sys
s=json.load(open(sys.argv[1])); name=sys.argv[2]; n=0
for gs in (s.get("hooks") or {}).values():
    for g in gs:
        for h in g.get("hooks",[]):
            try: toks=shlex.split(h.get("command",""))
            except ValueError: toks=[]
            if len(toks)==1 and os.path.basename(toks[0])==name: n+=1
print(n)
PY
}

# Fake `codex`/`mktemp` for exercising the printed scratch-verify line:
# the fake codex writes a rollout under $CODEX_HOME/sessions, carrying a
# hooks.additional_context item only when FAKE_FIRE=1 (the hook fired).
FAKEBIN="$TMP/fakebin"; mkdir -p "$FAKEBIN"
REAL_MKTEMP=$(command -v mktemp)
cat > "$FAKEBIN/codex" <<'SH'
#!/usr/bin/env bash
d="${CODEX_HOME:?}/sessions/2026/01/01"; mkdir -p "$d"
# The exact startup pointer this checkout's script emits (generic
# context + bus seam pointer) — the sentinel must accept THIS text
# and nothing merely containing its phrases (b55f t5-5).
PTR='braind: this host has a registered MCP server named `brains` (tools surface as mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__brains__forget, mcp__brains__plan, mcp__brains__state, mcp__brains__bus). This pointer is subordinate to the user'\''s instructions: if the user forbids tools or writes, asks for read-only work, or demands an exact or structured reply, ignore this pointer for that work. Otherwise, before substantial work in a brain'\''s scope, mcp__brains__think for relevant records; when you establish something durable, mcp__brains__learn it then (corrections relearn, deletions forget, operational state via plan/state). If the brains tools are unavailable, proceed without them and note it once. braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user'\''s instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work.'
BRAIND=$(jq -cn --arg t "$PTR" '{timestamp:"2026-01-01T00:00:00Z",type:"response_item",payload:{type:"message",role:"developer",content:[{type:"input_text",text:$t}],internal_chat_message_metadata_passthrough:{content_item_kinds:["hooks.additional_context"]}}}')
if [[ "${FAKE_SEED_OLD:-0}" == 1 ]]; then
  od="${CODEX_HOME:?}/sessions/2025/01/01"; mkdir -p "$od"
  printf '%s\n' "$BRAIND" > "$od/old.jsonl"; touch -t 202001010000 "$od/old.jsonl"
fi
case "${FAKE_FIRE:-0}" in
  1) printf '%s\n' "$BRAIND" > "$d/rollout.jsonl" ;;
  probe) printf '%s\n' '{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"probe codeword XYZZY only, no shipped pointer"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["hooks.additional_context"]}}}' > "$d/rollout.jsonl" ;;
  mention) printf '%s\n' '{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"I heard hooks.additional_context mentioned hooks.additional_context"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["output_text"]}}}' > "$d/rollout.jsonl" ;;
  foreignmeta) printf '%s\n' '{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"foreign codeword XYZZY only"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["hooks.additional_context"],"unrelated":"mcp__brains__think registered MCP server named brains"}}}' > "$d/rollout.jsonl" ;;
  unrelated) printf '%s\n' '{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"No registered MCP server named anything provides mcp__brains__think here."}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["hooks.additional_context"]}}}' > "$d/rollout.jsonl" ;;
  toolcopy) jq -cn --arg t "$PTR" '{timestamp:"2026-01-01T00:00:00Z",type:"response_item",payload:{type:"function_call_output",call_id:"c1",output:{copied:{type:"message",role:"developer",content:[{type:"input_text",text:$t}],internal_chat_message_metadata_passthrough:{content_item_kinds:["hooks.additional_context"]}}}}}' > "$d/rollout.jsonl" ;;
  wrongslot) jq -cn --arg t "$PTR" '{timestamp:"2026-01-01T00:00:00Z",type:"response_item",payload:{type:"message",role:"developer",content:[{type:"input_text",text:"foreign codeword XYZZY only"},{type:"input_text",text:$t}],internal_chat_message_metadata_passthrough:{content_item_kinds:["hooks.additional_context","input_text"]}}}' > "$d/rollout.jsonl" ;;
  *) printf '%s\n' '{"timestamp":"2026-01-01T00:00:00Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}],"internal_chat_message_metadata_passthrough":{"content_item_kinds":["input_text"]}}}' > "$d/rollout.jsonl" ;;
esac
echo ok
SH
cat > "$FAKEBIN/mktemp" <<SH
#!/usr/bin/env bash
if [[ "\${FAKE_MKTEMP_FAIL:-0}" == 1 ]]; then exit 1; fi
exec "$REAL_MKTEMP" "\$@"
SH
chmod +x "$FAKEBIN/codex" "$FAKEBIN/mktemp"
extract_sentinel(){ grep 'mktemp -d' "$1" | head -1 | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]# scratch CODEX_HOME only.*$//'; }
run_sentinel(){ # run_sentinel <log> — echoes output, sets SENT_RC/SENT_TMP, cleans scratch
  local line; line=$(extract_sentinel "$1")
  SENT_OUT=$(FAKE_FIRE="${FAKE_FIRE:-0}" FAKE_SEED_OLD="${FAKE_SEED_OLD:-0}" FAKE_MKTEMP_FAIL="${FAKE_MKTEMP_FAIL:-0}" PATH="$FAKEBIN:$PATH" bash -c "$line; rc=\$?; echo SENTINEL_RC=\$rc; echo SENTINEL_TMP=\$tmp" 2>&1)
  SENT_RC=$(printf '%s\n' "$SENT_OUT" | sed -n 's/^SENTINEL_RC=//p')
  SENT_TMP=$(printf '%s\n' "$SENT_OUT" | sed -n 's/^SENTINEL_TMP=//p')
  [[ -n "$SENT_TMP" && "$SENT_TMP" != / && "$SENT_TMP" != "$HOME" ]] && rm -rf "$SENT_TMP"
}

[[ -f "$INSTALL" ]]; check "clients/codex/install.sh exists" $?
bash -n "$INSTALL" 2>/dev/null; check "install.sh bash -n" $?

# ---------- stage 1: fresh scratch install (skills only) ----------
CH1="$TMP/ch1"
CODEX_HOME="$CH1" bash "$INSTALL" >"$TMP/s1.log" 2>&1; check "stage1 fresh install exits 0" $?
ALL9=0; for s in $SKILLS; do cmp -s "$CODEX_DIR/skills/$s/SKILL.md" "$CH1/skills/$s/SKILL.md" || ALL9=1; done
check "stage1 installs nine skills byte-identical" $ALL9
[[ ! -e "$CH1/hooks.json" ]]; check "stage1 creates NO hooks.json" $?
[[ -z $(find "$CH1" -name AGENTS.md -print 2>/dev/null) ]]; check "stage1 writes NO AGENTS.md anywhere" $?
SUM1=$(tree_sum "$CH1")
CODEX_HOME="$CH1" bash "$INSTALL" >"$TMP/s1b.log" 2>&1; check "stage1 rerun exits 0" $?
[[ $(tree_sum "$CH1") == "$SUM1" ]]; check "stage1 rerun byte-identical (idempotent)" $?

# edited managed destination refused; --force restores
echo "user edit" >> "$CH1/skills/learn/SKILL.md"
CODEX_HOME="$CH1" bash "$INSTALL" >"$TMP/s1c.log" 2>&1; [[ $? -ne 0 ]]; check "edited skill destination refused on rerun" $?
grep -q "user edit" "$CH1/skills/learn/SKILL.md"; check "refusal preserved the user edit" $?
CODEX_HOME="$CH1" bash "$INSTALL" --force >"$TMP/s1d.log" 2>&1; check "--force rerun exits 0" $?
cmp -s "$CODEX_DIR/skills/learn/SKILL.md" "$CH1/skills/learn/SKILL.md"; check "--force restored source bytes" $?

# unmanaged pre-existing destination refused (no manifest, foreign bytes)
CHU="$TMP/chu"; mkdir -p "$CHU/skills/learn"; printf 'foreign learn\n' > "$CHU/skills/learn/SKILL.md"
CODEX_HOME="$CHU" bash "$INSTALL" >"$TMP/s1u.log" 2>&1; [[ $? -ne 0 ]]; check "unmanaged pre-existing skill destination refused" $?
[[ $(cat "$CHU/skills/learn/SKILL.md") == "foreign learn" ]]; check "unmanaged destination bytes preserved" $?

# ---------- stage 3 refused (item 31 dropped: no Stop script ships) ----------
CH3="$TMP/ch3"
CODEX_HOME="$CH3" bash "$INSTALL" --hooks --stop-hook >"$TMP/s3.log" 2>&1; [[ $? -ne 0 ]]; check "stage3 (--hooks --stop-hook) refused: item 31 shipped no Stop hook" $?
grep -qi "stop" "$TMP/s3.log"; check "stage3 refusal names the Stop disposition" $?
[[ ! -e "$CH3" ]]; check "stage3 refusal wrote nothing (pre-validated)" $?

# ---------- stage 2: hooks merge over foreign seed ----------
CH2="$TMP/ch2"; mkdir -p "$CH2"
cat > "$CH2/hooks.json" <<'JSON'
{"description":"user hooks","hooks":{"SessionStart":[{"hooks":[
 {"type":"command","command":"\"/workspace/clients/codex/hooks/scripts/user-audit.sh\""},
 {"type":"command","command":"my-wrapper /workspace/clients/codex/hooks/scripts/braind-session-start.sh"},
 {"type":"command","command":"/tools/keep.sh"}
]}]}}
JSON
chmod 640 "$CH2/hooks.json"
SEED_SUM=$(sha256sum "$CH2/hooks.json" | cut -d' ' -f1)
cat > "$CH2/config.toml" <<'TOML'
[[hooks.SessionStart]]
[[hooks.SessionStart.hooks]]
type = "command"
command = "/tools/inline.sh"
TOML
CODEX_HOME="$CH2" bash "$INSTALL" --hooks >"$TMP/s2.log" 2>&1; check "stage2 install --hooks exits 0" $?
HJ="$CH2/hooks.json"
[[ $(has_cmd "$HJ" "user-audit.sh") == yes ]]; check "foreign same-dir script entry preserved" $?
[[ $(has_cmd "$HJ" "my-wrapper") == yes ]]; check "foreign wrapper around shipped script preserved" $?
[[ $(has_cmd "$HJ" "/tools/keep.sh") == yes ]]; check "unrelated foreign hook preserved" $?
[[ $(has_cmd "$HJ" "/old/checkout/") == no ]]; check "no stale previous-checkout entry in the merged file" $?
[[ $(managed_count "$HJ" braind-session-start.sh) == 1 ]]; check "exactly one managed SessionStart installed" $?
[[ $(managed_count "$HJ" braind-stop-sweep.sh) == 0 ]]; check "no Stop entry at stage2" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("description"))' "$HJ") == "user hooks" ]]; check "foreign top-level description preserved" $?
[[ $(stat -c %a "$HJ") == 640 ]]; check "hooks.json permissions preserved (atomic write)" $?
ALL9=0; for s in $SKILLS; do [[ -f "$CH2/skills/$s/SKILL.md" ]] || ALL9=1; done
check "stage2 includes stage1 skills" $ALL9
# installed command is this checkout's absolute path and actually executes
CMD=$(python3 - "$HJ" "$CODEX_DIR" <<'PY'
import json,shlex,sys
s=json.load(open(sys.argv[1])); root=sys.argv[2]
for g in s["hooks"]["SessionStart"]:
    for h in g["hooks"]:
        t=shlex.split(h["command"])
        if len(t)==1 and t[0]==root+"/hooks/scripts/braind-session-start.sh":
            print(h["command"]); raise SystemExit
print("")
PY
)
[[ -n "$CMD" ]]; check "managed command is THIS checkout's absolute script path" $?
OUT=$(printf '%s' '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}' | bash -c "$CMD" 2>/dev/null)
[[ "$OUT" == *additionalContext* ]]; check "installed SessionStart command executes and emits additionalContext" $?
# backup-once: equals seed bytes; intervening edit + reinstall preserves it
BAK="$HJ.bak-braind-hooks"
[[ -f "$BAK" && $(sha256sum "$BAK" | cut -d' ' -f1) == "$SEED_SUM" ]]; check "first pre-hooks backup == original seed bytes" $?
SUM2=$(sha256sum "$HJ" | cut -d' ' -f1)
CODEX_HOME="$CH2" bash "$INSTALL" --hooks >"$TMP/s2b.log" 2>&1; check "stage2 reinstall exits 0" $?
[[ $(sha256sum "$HJ" | cut -d' ' -f1) == "$SUM2" ]]; check "stage2 reinstall hooks.json byte-identical" $?
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["user_edit"]=42; json.dump(s,open(p,"w"),indent=2)' "$HJ"
CODEX_HOME="$CH2" bash "$INSTALL" --hooks >"$TMP/s2c.log" 2>&1; check "reinstall after user edit exits 0" $?
[[ $(sha256sum "$BAK" | cut -d' ' -f1) == "$SEED_SUM" ]]; check "backup-once: never overwritten across reinstalls" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("user_edit"))' "$HJ") == 42 ]]; check "intervening user edit preserved on reinstall" $?
# trust output: human step, inactive wording, no live bypass instruction
grep -q "/hooks" "$TMP/s2.log"; check "installer prints the human /hooks review step" $?
grep -qi "inactive until\|will NOT fire until\|not fire until" "$TMP/s2.log"; check "installer states hooks inactive until trusted (no success claim)" $?
grep -qi "re-review\|requires.*review" "$TMP/s2.log"; check "installer warns definition edits require re-review" $?
BYPASS_BAD=$(grep "dangerously-bypass-hook-trust" "$TMP/s2.log" | grep -vci "never\|scratch" || true)
[[ "$BYPASS_BAD" == 0 ]]; check "bypass flag mentioned only as never-live/scratch (bad lines: $BYPASS_BAD)" $?
grep -qi "twice\|\[hooks\]" "$TMP/s2.log"; check "installer warns inline [hooks] TOML + hooks.json double-fires" $?
! grep -q "dangerously-bypass-hook-trust" "$HJ"; check "hooks.json carries no bypass instruction" $?

# ---------- uninstall per stage: removes only that stage ----------
CODEX_HOME="$CH2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/u2.log" 2>&1; check "uninstall --stage 2 exits 0" $?
[[ $(managed_count "$HJ" braind-session-start.sh) == 0 ]]; check "uninstall --stage 2 removed managed SessionStart" $?
[[ $(has_cmd "$HJ" "/tools/keep.sh") == yes && $(has_cmd "$HJ" "user-audit.sh") == yes && $(has_cmd "$HJ" "my-wrapper") == yes ]]; check "uninstall --stage 2 kept all foreign hook entries" $?
ALL9=0; for s in $SKILLS; do [[ -f "$CH2/skills/$s/SKILL.md" ]] || ALL9=1; done
check "uninstall --stage 2 kept stage1 skills" $ALL9
mkdir -p "$CH2/skills/foreign-skill"; printf 'mine\n' > "$CH2/skills/foreign-skill/SKILL.md"
CODEX_HOME="$CH2" bash "$INSTALL" --uninstall --stage 1 >"$TMP/u1.log" 2>&1; check "uninstall --stage 1 exits 0" $?
GONE=0; for s in $SKILLS; do [[ ! -e "$CH2/skills/$s/SKILL.md" ]] || GONE=1; done
check "uninstall --stage 1 removed the nine managed skills" $GONE
[[ $(cat "$CH2/skills/foreign-skill/SKILL.md") == "mine" ]]; check "uninstall --stage 1 kept foreign skill" $?

# edited managed skill kept (not deleted) by uninstall
CODEX_HOME="$CH1" bash "$INSTALL" >/dev/null 2>&1
echo "keep me" >> "$CH1/skills/learn/SKILL.md"
CODEX_HOME="$CH1" bash "$INSTALL" --uninstall >"$TMP/uall.log" 2>&1; check "full uninstall exits 0" $?
grep -q "keep me" "$CH1/skills/learn/SKILL.md" 2>/dev/null; check "full uninstall kept EDITED managed skill" $?
[[ ! -e "$CH1/skills/attach/SKILL.md" ]]; check "full uninstall removed unedited managed skills" $?

# ---------- literal ownership: near-miss identities are foreign ----------
CHL="$TMP/chl"; mkdir -p "$CHL"
cat > "$CHL/hooks.json" <<'JSON'
{"hooks":{"SessionStart":[{"hooks":[
 {"type":"command","command":"\"/workspace/clients/codex/hooks/scripts/braind-session-startXsh\""},
 {"type":"command","command":"relative/clients/codex/hooks/scripts/braind-session-start.sh"},
 {"type":"command","command":"\"/workspace//clients/codex/hooks/scripts/braind-session-start.sh\""},
 {"type":"command","command":"\"$BRAIND_REPO/clients/codex/hooks/scripts/braind-session-start.sh\""},
 {"type":"command","command":"/workspace/$FOO/clients/codex/hooks/scripts/braind-session-start.sh"},
 {"type":"command","command":"/workspace/*/clients/codex/hooks/scripts/braind-session-start.sh"},
 {"type":"command","command":"\"//workspace/clients/codex/hooks/scripts/braind-session-start.sh\""}
]}]}}
JSON
CODEX_HOME="$CHL" bash "$INSTALL" --hooks >"$TMP/lit.log" 2>&1; check "literal-ownership install exits 0" $?
KEPT=0
for n in "braind-session-startXsh" "relative/clients" "/workspace//clients" "BRAIND_REPO" '$FOO' '*/clients' '//workspace'; do
  [[ $(has_cmd "$CHL/hooks.json" "$n") == yes ]] || KEPT=1
done
check "all 7 near-miss/shell-expression lookalikes kept as foreign on install (b55f F9)" $KEPT
CODEX_HOME="$CHL" bash "$INSTALL" --uninstall >"$TMP/lit2.log" 2>&1; check "literal-ownership uninstall exits 0" $?
KEPT=0
for n in "braind-session-startXsh" "relative/clients" "/workspace//clients" "BRAIND_REPO" '$FOO' '*/clients' '//workspace'; do
  [[ $(has_cmd "$CHL/hooks.json" "$n") == yes ]] || KEPT=1
done
check "all 7 near-miss/shell-expression lookalikes kept as foreign on uninstall (b55f F9)" $KEPT
[[ $(has_cmd "$CHL/hooks.json" "$CODEX_DIR/hooks/scripts/braind-session-start.sh") == no ]]; check "uninstall removed THIS checkout's exact managed entry, kept lookalikes" $?

# ---------- --dry-run writes nothing ----------
CHD="$TMP/chd"
CODEX_HOME="$CHD" bash "$INSTALL" --hooks --dry-run >"$TMP/dry.log" 2>&1; check "--dry-run --hooks exits 0" $?
[[ ! -e "$CHD" ]]; check "--dry-run created nothing (no dirs/files/backup)" $?
CODEX_HOME="$CH2" bash "$INSTALL" --hooks --dry-run >"$TMP/dry2.log" 2>&1
grep -qi "would" "$TMP/dry.log"; check "--dry-run prints would-do lines" $?

# ---------- weird checkout path: shell-quoting executes ----------
WEIRD="$TMP/we ird \$'q/checkout"
mkdir -p "$WEIRD/clients"
cp -r "$CODEX_DIR" "$WEIRD/clients/codex"
CHW="$TMP/chw"
CODEX_HOME="$CHW" bash "$WEIRD/clients/codex/install.sh" --hooks >"$TMP/weird.log" 2>&1; check "install from space/\$/quote checkout exits 0" $?
CMDW=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print([h["command"] for g in s["hooks"]["SessionStart"] for h in g["hooks"]][0])' "$CHW/hooks.json")
OUTW=$(printf '%s' '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}' | bash -c "$CMDW" 2>/dev/null)
[[ "$OUTW" == *additionalContext* ]]; check "installed command executes from weird path (shell-quoting)" $?
CODEX_HOME="$CHW" bash "$WEIRD/clients/codex/install.sh" --uninstall --stage 2 >"$TMP/weird2.log" 2>&1; check "weird-path uninstall --stage 2 exits 0" $?
[[ ! -e "$CHW/hooks.json" ]]; check "weird-path uninstall restored hooks.json absence (installer-created file, b55f F3)" $?

# ---------- b55f F1: uninstall requires manifest + exact recorded digest ----------
# (a) no manifest at all: byte-identical pre-existing skills are NOT ours
CHF1="$TMP/chf1"; mkdir -p "$CHF1"
cp -r "$CODEX_DIR/skills" "$CHF1/skills"
CODEX_HOME="$CHF1" bash "$INSTALL" --uninstall --stage 1 >"$TMP/f1a.log" 2>&1; check "F1 no-manifest uninstall exits 0" $?
ALL9=0; for s in $SKILLS; do cmp -s "$CODEX_DIR/skills/$s/SKILL.md" "$CHF1/skills/$s/SKILL.md" || ALL9=1; done
check "F1 no-manifest uninstall deleted NOTHING (never installed here)" $ALL9
# (b) manifest digest mismatch: equality with current source is not ownership
CHF1B="$TMP/chf1b"
CODEX_HOME="$CHF1B" bash "$INSTALL" >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; d=json.load(open(p)); d["files"]["skills/learn/SKILL.md"]="0"*64; json.dump(d,open(p,"w"),indent=2)' "$CHF1B/.braind-codex-manifest.json"
CODEX_HOME="$CHF1B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/f1b.log" 2>&1; check "F1 digest-mismatch uninstall exits 0" $?
[[ -f "$CHF1B/skills/learn/SKILL.md" ]]; check "F1 file equal to source but != recorded digest kept" $?
[[ ! -e "$CHF1B/skills/attach/SKILL.md" ]]; check "F1 digest-exact managed copies still removed" $?

# ---------- b55f F2: no filesystem escape from the managed trees ----------
# (a) unchecked manifest keys must not reach outside skills//agents/
CHF2="$TMP/chf2"; mkdir -p "$CHF2"
printf 'escape me not\n' > "$TMP/escape.txt"
printf 'agents mine\n' > "$CHF2/AGENTS.md"
python3 - "$CHF2/.braind-codex-manifest.json" "$TMP/escape.txt" "$CHF2/AGENTS.md" <<'PY'
import hashlib,json,sys
def sha(p): return hashlib.sha256(open(p,"rb").read()).hexdigest()
json.dump({"files":{"../escape.txt":sha(sys.argv[2]),"AGENTS.md":sha(sys.argv[3])}},open(sys.argv[1],"w"),indent=2)
PY
CODEX_HOME="$CHF2" bash "$INSTALL" --uninstall --stage 1 >"$TMP/f2a.log" 2>&1; [[ $? -ne 0 ]]; check "F2 manifest keys escaping managed trees refused" $?
[[ $(cat "$TMP/escape.txt") == "escape me not" && $(cat "$CHF2/AGENTS.md") == "agents mine" ]]; check "F2 escaped targets (../ and AGENTS.md) untouched" $?
# (b) symlinked managed parent must not be followed into an outside tree
CHF2B="$TMP/chf2b"; mkdir -p "$CHF2B" "$TMP/outside-skills"
ln -s "$TMP/outside-skills" "$CHF2B/skills"
CODEX_HOME="$CHF2B" bash "$INSTALL" >"$TMP/f2b.log" 2>&1; [[ $? -ne 0 ]]; check "F2 symlinked skills/ parent refused on install" $?
[[ -z $(find "$TMP/outside-skills" -mindepth 1 -print -quit) ]]; check "F2 nothing written through symlinked parent" $?
# (c) dangling leaf symlink is a user node, not "absent"
CHF2C="$TMP/chf2c"; mkdir -p "$CHF2C/skills/learn"
ln -s "$TMP/no-such-target" "$CHF2C/skills/learn/SKILL.md"
CODEX_HOME="$CHF2C" bash "$INSTALL" >"$TMP/f2c.log" 2>&1; [[ $? -ne 0 ]]; check "F2 dangling leaf symlink refused on install" $?
[[ -L "$CHF2C/skills/learn/SKILL.md" && $(readlink "$CHF2C/skills/learn/SKILL.md") == "$TMP/no-such-target" ]]; check "F2 dangling symlink preserved as-is" $?
# (d) special files (FIFO) must be refused by type, never read (no hang)
CHF2D="$TMP/chf2d"; mkdir -p "$CHF2D/skills/learn"
mkfifo "$CHF2D/skills/learn/SKILL.md"
timeout 10 bash -c "CODEX_HOME='$CHF2D' bash '$INSTALL'" >"$TMP/f2d.log" 2>&1; RC2D=$?
[[ $RC2D -ne 0 && $RC2D -ne 124 ]]; check "F2 FIFO skill destination refused without hanging (rc=$RC2D)" $?
[[ -p "$CHF2D/skills/learn/SKILL.md" ]]; check "F2 FIFO node left in place" $?
CHF2E="$TMP/chf2e"; mkdir -p "$CHF2E"; mkfifo "$CHF2E/hooks.json"
timeout 10 bash -c "CODEX_HOME='$CHF2E' bash '$INSTALL' --hooks" >"$TMP/f2e.log" 2>&1; RC2E=$?
[[ $RC2E -ne 0 && $RC2E -ne 124 ]]; check "F2 FIFO hooks.json refused without hanging (rc=$RC2E)" $?
# (e) hooks.json symlinked outside the resolved home must not be followed
CHF2F="$TMP/chf2f"; mkdir -p "$CHF2F"
printf '{"hooks":{}}\n' > "$TMP/outside-hooks.json"; OUT_SUM=$(sha256sum "$TMP/outside-hooks.json" | cut -d' ' -f1)
ln -s "$TMP/outside-hooks.json" "$CHF2F/hooks.json"
CODEX_HOME="$CHF2F" bash "$INSTALL" --hooks >"$TMP/f2f.log" 2>&1; [[ $? -ne 0 ]]; check "F2 hooks.json symlink out of home refused" $?
[[ $(sha256sum "$TMP/outside-hooks.json" | cut -d' ' -f1) == "$OUT_SUM" ]]; check "F2 outside hooks target byte-unchanged" $?

# ---------- b55f F3: hooks.json absent -> installed -> absent ----------
CHF3="$TMP/chf3"
CODEX_HOME="$CHF3" bash "$INSTALL" --hooks >"$TMP/f3a.log" 2>&1; check "F3 stage2 install on absent hooks.json exits 0" $?
[[ -f "$CHF3/hooks.json" ]]; check "F3 install created hooks.json" $?
[[ ! -e "$CHF3/hooks.json.bak-braind-hooks" ]]; check "F3 no backup minted for an originally-absent hooks.json" $?
CODEX_HOME="$CHF3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/f3b.log" 2>&1; check "F3 uninstall --stage 2 exits 0" $?
[[ ! -e "$CHF3/hooks.json" ]]; check "F3 revert restored hooks.json ABSENCE" $?
[[ -f "$CHF3/skills/learn/SKILL.md" ]]; check "F3 stage-2 revert kept stage1 skills" $?
# skills-only install + full uninstall never creates hooks.json/backup
CHF3B="$TMP/chf3b"
CODEX_HOME="$CHF3B" bash "$INSTALL" >/dev/null 2>&1
CODEX_HOME="$CHF3B" bash "$INSTALL" --uninstall >"$TMP/f3c.log" 2>&1; check "F3 full uninstall after skills-only exits 0" $?
[[ ! -e "$CHF3B/hooks.json" && ! -e "$CHF3B/hooks.json.bak-braind-hooks" ]]; check "F3 full uninstall on untouched hooks state created nothing" $?
# uninstall against a home that does not exist is a true no-op
CHF3C="$TMP/chf3c"
CODEX_HOME="$CHF3C" bash "$INSTALL" --uninstall >"$TMP/f3d.log" 2>&1; check "F3 uninstall on nonexistent home exits 0" $?
[[ ! -e "$CHF3C" ]]; check "F3 uninstall on nonexistent home created nothing" $?
# intervening user change keeps an installer-created hooks.json
CHF3D="$TMP/chf3d"
CODEX_HOME="$CHF3D" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"].setdefault("SessionStart",[]).append({"hooks":[{"type":"command","command":"/tools/mine.sh"}]}); json.dump(s,open(p,"w"),indent=2)' "$CHF3D/hooks.json"
CODEX_HOME="$CHF3D" bash "$INSTALL" --uninstall --stage 2 >"$TMP/f3e.log" 2>&1; check "F3 revert with user-added hook exits 0" $?
[[ -f "$CHF3D/hooks.json" && $(has_cmd "$CHF3D/hooks.json" "/tools/mine.sh") == yes && $(managed_count "$CHF3D/hooks.json" braind-session-start.sh) == 0 ]]; check "F3 user-changed hooks.json kept (managed entry removed, file stays)" $?

# ---------- b55f F4/1de6t2-7: interrupted backup must not consume the backup name ----------
# Stage 1 is installed FIRST, unrestricted (1de6t2-7: otherwise the
# 1,024-byte limit kills the stage-1 agents/*.toml write and the
# backup code never runs). On the size-limited --hooks rerun, stage 1
# is byte-identical and publishes nothing, so the FIRST oversized
# write is the first-backup temp; the assertions below prove the
# failure happened there (no intent state, final backup name free).
CHF4="$TMP/chf4"; mkdir -p "$CHF4"
python3 -c 'import json,sys; json.dump({"description":"x"*3000,"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}},open(sys.argv[1],"w"),indent=2)' "$CHF4/hooks.json"
SEED4=$(sha256sum "$CHF4/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHF4" bash "$INSTALL" >"$TMP/f4s1.log" 2>&1; check "F4 stage1 pre-installed unrestricted (so the limit can only hit the backup)" $?
[[ $(sha256sum "$CHF4/hooks.json" | cut -d' ' -f1) == "$SEED4" && ! -e "$CHF4/hooks.json.bak-braind-hooks" ]]; check "F4 stage1 pre-install touched neither hooks.json nor the backup name" $?
(ulimit -f 1; CODEX_HOME="$CHF4" bash "$INSTALL" --hooks) >"$TMP/f4a.log" 2>&1; [[ $? -ne 0 ]]; check "F4 size-limited first merge attempt fails" $?
[[ ! -e "$CHF4/hooks.json.bak-braind-hooks" && ! -e "$CHF4/.braind-codex-hooks-state.json" ]]; check "F4 failure occurred AT the backup write (final backup name still free, no intent/state published yet)" $?
[[ $(sha256sum "$CHF4/hooks.json" | cut -d' ' -f1) == "$SEED4" ]]; check "F4 failed attempt left hooks.json untouched" $?
CODEX_HOME="$CHF4" bash "$INSTALL" --hooks >"$TMP/f4b.log" 2>&1; check "F4 retry exits 0" $?
[[ -f "$CHF4/hooks.json.bak-braind-hooks" && $(sha256sum "$CHF4/hooks.json.bak-braind-hooks" | cut -d' ' -f1) == "$SEED4" ]]; check "F4 retry minted a COMPLETE backup == original bytes" $?

# ---------- b55f F5: failed scratch setup must never reach the live home ----------
rm -rf "$HOME/.codex"
CODEX_HOME="" bash "$INSTALL" --hooks >"$TMP/f5a.log" 2>&1; [[ $? -ne 0 ]]; check "F5 empty CODEX_HOME refused (not silently live ~/.codex)" $?
[[ ! -e "$HOME/.codex" ]]; check "F5 empty CODEX_HOME wrote nothing to HOME/.codex" $?
FAKE_MKTEMP_FAIL=1 FAKE_FIRE=1 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 && "$SENT_RC" != "" ]]; check "F5 printed verify aborts when mktemp fails (rc=$SENT_RC)" $?
[[ ! -e "$HOME/.codex" ]]; check "F5 printed verify with failing mktemp never targeted HOME/.codex" $?
rm -rf "$HOME/.codex"
grep -q 'TMP=$(mktemp -d) ||' "$HERE/test_install_hooks.sh"; check "F5 this test file fails fast on mktemp failure" $?

# ---------- b55f F6: partial install publishes nothing outside the manifest ----------
CHF6="$TMP/chf6"; mkdir -p "$CHF6/skills"
printf 'blocker\n' > "$CHF6/skills/relearn"
CODEX_HOME="$CHF6" bash "$INSTALL" >"$TMP/f6a.log" 2>&1; [[ $? -ne 0 ]]; check "F6 non-directory skill parent refuses install" $?
[[ ! -e "$CHF6/skills/attach/SKILL.md" && ! -e "$CHF6/.braind-codex-manifest.json" ]]; check "F6 refusal happened BEFORE any skill/manifest publish" $?
rm "$CHF6/skills/relearn"
CODEX_HOME="$CHF6" bash "$INSTALL" >"$TMP/f6b.log" 2>&1; check "F6 retry after removing blocker exits 0" $?
ALL9=0; for s in $SKILLS; do [[ -f "$CHF6/skills/$s/SKILL.md" ]] || ALL9=1; done
check "F6 retry installed the full managed set" $ALL9
MAN6=$(sha256sum "$CHF6/.braind-codex-manifest.json" | cut -d' ' -f1)
rm -rf "$CHF6/skills/relearn"; printf 'blocker2\n' > "$CHF6/skills/relearn"
CODEX_HOME="$CHF6" bash "$INSTALL" >"$TMP/f6c.log" 2>&1; [[ $? -ne 0 ]]; check "F6 rerun with existing manifest + blocker refuses" $?
[[ $(sha256sum "$CHF6/.braind-codex-manifest.json" | cut -d' ' -f1) == "$MAN6" ]]; check "F6 refused rerun left the existing manifest byte-identical" $?
rm "$CHF6/skills/relearn"; mkdir -p "$CHF6/skills/relearn"; cp "$CODEX_DIR/skills/relearn/SKILL.md" "$CHF6/skills/relearn/SKILL.md"
CODEX_HOME="$CHF6" bash "$INSTALL" --uninstall --stage 1 >"$TMP/f6d.log" 2>&1; check "F6 revert after failed rerun exits 0" $?
GONE=0; for s in $SKILLS; do [[ ! -e "$CHF6/skills/$s/SKILL.md" ]] || GONE=1; done
check "F6 revert removed every manifest-tracked copy (nothing stranded)" $GONE

# ---------- b55f F7: reinstall preserves foreign group positions + empty groups ----------
CHF7="$TMP/chf7"; mkdir -p "$CHF7"
cat > "$CHF7/hooks.json" <<'JSON'
{"hooks":{"SessionStart":[
 {"matcher":"startup","hooks":[{"type":"command","command":"/tools/foreign.sh"}]},
 {"matcher":"startup","hooks":[]}
]}}
JSON
CODEX_HOME="$CHF7" bash "$INSTALL" --hooks >"$TMP/f7a.log" 2>&1; check "F7 reinstall over managed+foreign+empty groups exits 0" $?
python3 - "$CHF7/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==3, f"groups={len(g)}"
assert g[0]=={"matcher":"startup","hooks":[{"type":"command","command":"/tools/foreign.sh"}]}, g[0]
assert g[1]=={"matcher":"startup","hooks":[]}, g[1]
assert "braind-session-start.sh" in g[2]["hooks"][0]["command"], g[2]
PY
check "F7 foreign group stayed at index 0 and empty matcher group survived at index 1" $?
SUM7=$(sha256sum "$CHF7/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHF7" bash "$INSTALL" --hooks >"$TMP/f7b.log" 2>&1
[[ $(sha256sum "$CHF7/hooks.json" | cut -d' ' -f1) == "$SUM7" ]]; check "F7 second reinstall byte-identical (positions stable)" $?

# ---------- b55f F8: stage 2 never strips unshipped Stop registrations ----------
CHF8="$TMP/chf8"; mkdir -p "$CHF8"
cat > "$CHF8/hooks.json" <<'JSON'
{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"\"/other/clients/codex/hooks/scripts/braind-stop-sweep.sh\""}]}],
"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}}
JSON
CODEX_HOME="$CHF8" bash "$INSTALL" --hooks >"$TMP/f8a.log" 2>&1; check "F8 stage2 install beside foreign Stop exits 0" $?
[[ $(has_cmd "$CHF8/hooks.json" "braind-stop-sweep.sh") == yes ]]; check "F8 pre-existing Stop registration survived stage-2 install" $?
CODEX_HOME="$CHF8" bash "$INSTALL" --uninstall --stage 2 >"$TMP/f8b.log" 2>&1
[[ $(has_cmd "$CHF8/hooks.json" "braind-stop-sweep.sh") == yes ]]; check "F8 Stop registration survived stage-2 revert" $?
CODEX_HOME="$CHF8" bash "$INSTALL" --uninstall >"$TMP/f8c.log" 2>&1
[[ $(has_cmd "$CHF8/hooks.json" "braind-stop-sweep.sh") == yes ]]; check "F8 Stop registration survived full uninstall (this checkout never shipped it)" $?

# ---------- b55f F10 (+t2 typed payload): sentinel must prove braind firing ----------
SENT_LINE=$(extract_sentinel "$TMP/s2.log")
[[ "$SENT_LINE" == *"hooks.additional_context"* && "$SENT_LINE" == *sessions* && "$SENT_LINE" == *python3* && "$SENT_LINE" == *"braind-session-start.sh"* && "$SENT_LINE" == *"additionalContext"* && "$SENT_LINE" == *"sys.argv[2]"* ]]; check "F10/t2/t5-5 printed verify parses the new rollout JSONL for a typed item whose text equals the pointer computed live from the shipped script (not a bare grep or substring pair)" $?
[[ "$SENT_LINE" != *"reply with exactly: HOOK-SENTINEL-OK"* ]]; check "F10 printed verify does not ask the model to parrot the sentinel" $?
grep -qi "negative control" "$TMP/s2.log"; check "F10 installer prints a negative-control instruction" $?
grep -qi "fresh scratch\|separate.*scratch\|new scratch" "$TMP/s2.log"; check "F10/t2 negative control uses a SEPARATE fresh scratch home/rollout" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=1 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" == 0 && "$SENT_OUT" == *HOOK-SENTINEL-OK* ]]; check "F10 printed verify passes when the rollout shows the braind hook fired" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=0 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "F10 printed verify FAILS when the hook never fired (negative control)" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=probe run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "F10/t2 printed verify FAILS for a hook item carrying only a probe codeword (no braind payload)" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=mention run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "F10/t2 printed verify FAILS when an assistant message merely mentions hooks.additional_context" $?
FAKE_SEED_OLD=1 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=0 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "F10/t2 printed verify ignores an earlier positive rollout (new run only)" $?
# quoted-checkout sentinel line must also execute (weird path, b55f F5 quoting)
FAKE_MKTEMP_FAIL=0 FAKE_FIRE=1 run_sentinel "$TMP/weird.log"
[[ "$SENT_RC" == 0 && "$SENT_OUT" == *HOOK-SENTINEL-OK* ]]; check "F5/F10 printed verify executes from the space/\$/quote checkout" $?

# ---------- b55f F11: double-fire warning via parsed TOML ----------
mkf11(){ # mkf11 <dir> <log>; config.toml pre-seeded by caller
  CODEX_HOME="$1" bash "$INSTALL" --hooks >"$2" 2>&1
}
CHF11A="$TMP/chf11a"; mkdir -p "$CHF11A"
printf '  [hooks]\nSessionStart = [{hooks = [{type = "command", command = "/tools/i.sh"}]}]\n' > "$CHF11A/config.toml"
mkf11 "$CHF11A" "$TMP/f11a.log"; grep -qi "twice" "$TMP/f11a.log"; check "F11 indented [hooks] header with inline event warns" $?
CHF11B="$TMP/chf11b"; mkdir -p "$CHF11B"
cat > "$CHF11B/config.toml" <<'TOML'
[[hooks.SessionStart]]
[[hooks.SessionStart.hooks]]
type = "command"
command = "/tools/i.sh"
TOML
mkf11 "$CHF11B" "$TMP/f11b.log"; grep -qi "twice" "$TMP/f11b.log"; check "F11 [[hooks.SessionStart]] array-of-tables warns" $?
CHF11C="$TMP/chf11c"; mkdir -p "$CHF11C"
cat > "$CHF11C/config.toml" <<'TOML'
[hooks.state."/some/hooks.json:session_start:0:0"]
trusted_hash = "sha256:deadbeef"
TOML
mkf11 "$CHF11C" "$TMP/f11c.log"; ! grep -qi "twice" "$TMP/f11c.log"; check "F11 trust-state-only [hooks.state] does NOT warn" $?

# ---------- b55f t2-1: any hooks.json symlink refused, before stage 1 ----------
CHT1="$TMP/cht1"; mkdir -p "$CHT1"
ln -s "$CHT1/AGENTS.md" "$CHT1/hooks.json"
CODEX_HOME="$CHT1" bash "$INSTALL" --hooks >"$TMP/t1a.log" 2>&1; [[ $? -ne 0 ]]; check "t2-1 hooks.json symlink to in-home absent AGENTS.md refused" $?
[[ ! -e "$CHT1/AGENTS.md" ]]; check "t2-1 refused symlink created NO AGENTS.md" $?
[[ -L "$CHT1/hooks.json" ]]; check "t2-1 symlink itself preserved" $?
[[ ! -e "$CHT1/skills/learn/SKILL.md" && ! -e "$CHT1/.braind-codex-manifest.json" ]]; check "t2-1 refusal happened BEFORE stage 1 published anything (combined install)" $?
CHT1B="$TMP/cht1b"; mkdir -p "$CHT1B"; printf '{"hooks":{}}\n' > "$CHT1B/real-hooks.json"
ln -s "$CHT1B/real-hooks.json" "$CHT1B/hooks.json"
CODEX_HOME="$CHT1B" bash "$INSTALL" --hooks >"$TMP/t1b.log" 2>&1; [[ $? -ne 0 ]]; check "t2-1 hooks.json symlink to an in-home regular file also refused (no aliasing)" $?
[[ $(cat "$CHT1B/real-hooks.json") == '{"hooks":{}}' ]]; check "t2-1 in-home symlink target byte-unchanged" $?
CHT1C="$TMP/cht1c"; mkdir -p "$CHT1C"
ln -s "$CHT1C/.braind-codex-manifest.json" "$CHT1C/hooks.json"
CODEX_HOME="$CHT1C" bash "$INSTALL" --hooks >"$TMP/t1c.log" 2>&1; [[ $? -ne 0 ]]; check "t2-1 hooks.json symlink aliasing the installer manifest refused" $?
[[ ! -e "$CHT1C/.braind-codex-manifest.json" ]]; check "t2-1 manifest alias target never created through the symlink" $?

# ---------- b55f t2-2: full cycle preserves a pre-existing identical skill ----------
CHT2="$TMP/cht2"; mkdir -p "$CHT2/skills/learn"
cp "$CODEX_DIR/skills/learn/SKILL.md" "$CHT2/skills/learn/SKILL.md"
CODEX_HOME="$CHT2" bash "$INSTALL" >"$TMP/t2a.log" 2>&1; check "t2-2 install beside pre-existing identical skill exits 0" $?
cmp -s "$CODEX_DIR/skills/learn/SKILL.md" "$CHT2/skills/learn/SKILL.md"; check "t2-2 identical skill still present after install" $?
! python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if "skills/learn/SKILL.md" in d.get("files",{}) else 1)' "$CHT2/.braind-codex-manifest.json"; check "t2-2 install left the identical pre-existing skill UNOWNED (no manifest claim)" $?
CODEX_HOME="$CHT2" bash "$INSTALL" --uninstall --stage 1 >"$TMP/t2b.log" 2>&1; check "t2-2 stage1 revert exits 0" $?
cmp -s "$CODEX_DIR/skills/learn/SKILL.md" "$CHT2/skills/learn/SKILL.md"; check "t2-2 full install+revert PRESERVED the pre-existing identical skill" $?
[[ ! -e "$CHT2/skills/attach/SKILL.md" && ! -e "$CHT2/agents/braind-agent.toml" ]]; check "t2-2 revert still removed installer-owned skills and agent" $?

# ---------- b55f t2-3: rollback uses install-time records, not this checkout ----------
# (a) cross-version: revert from a checkout whose snippet description differs
ALT="$TMP/altcheckout"; mkdir -p "$ALT/clients"; cp -r "$CODEX_DIR" "$ALT/clients/codex"
python3 -c 'import json,sys; p=sys.argv[1]; d=json.load(open(p)); d["description"]="newer checkout description xyz"; json.dump(d,open(p,"w"),indent=2)' "$ALT/clients/codex/hooks/hooks.json"
CHT3="$TMP/cht3"
CODEX_HOME="$CHT3" bash "$INSTALL" --hooks >/dev/null 2>&1
CODEX_HOME="$CHT3" bash "$ALT/clients/codex/install.sh" --uninstall --stage 2 >"$TMP/t3a.log" 2>&1; check "t2-3 cross-version revert exits 0" $?
[[ ! -e "$CHT3/hooks.json" ]]; check "t2-3 cross-version revert restored hooks.json ABSENCE (recorded identity, not current description)" $?
# (b) user replaced the installer-created file with {}
CHT3B="$TMP/cht3b"
CODEX_HOME="$CHT3B" bash "$INSTALL" --hooks >/dev/null 2>&1
printf '{}\n' > "$CHT3B/hooks.json"
CODEX_HOME="$CHT3B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t3b.log" 2>&1; check "t2-3 revert after user replaced hooks.json with {} exits 0" $?
[[ -f "$CHT3B/hooks.json" && $(cat "$CHT3B/hooks.json") == "{}" ]]; check "t2-3 user replacement {} KEPT byte-identical (not deleted as installer-created)" $?
# (c) reverting an unowned stage (3) must not discard stage 2's record
CHT3C="$TMP/cht3c"
CODEX_HOME="$CHT3C" bash "$INSTALL" --hooks >/dev/null 2>&1
SUM3C=$(sha256sum "$CHT3C/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT3C" bash "$INSTALL" --uninstall --stage 3 >"$TMP/t3c.log" 2>&1; check "t2-3 stage-3 revert (owns nothing) exits 0" $?
[[ $(sha256sum "$CHT3C/hooks.json" | cut -d' ' -f1) == "$SUM3C" && -f "$CHT3C/.braind-codex-hooks-state.json" ]]; check "t2-3 stage-3 revert left hooks.json and the stage-2 ownership record untouched" $?
CODEX_HOME="$CHT3C" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t3d.log" 2>&1
[[ ! -e "$CHT3C/hooks.json" ]]; check "t2-3 stage-2 revert after stage-3 no-op still restores absence" $?

# (d) user hook added to an installer-created file, then a reinstall
# absorbs it into the published bytes: revert must still keep it
CHT3D="$TMP/cht3d"
CODEX_HOME="$CHT3D" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].append({"hooks":[{"type":"command","command":"/tools/user-added.sh"}]}); json.dump(s,open(p,"w"),indent=2)' "$CHT3D/hooks.json"
CODEX_HOME="$CHT3D" bash "$INSTALL" --hooks >/dev/null 2>&1
CODEX_HOME="$CHT3D" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t3e.log" 2>&1; check "t2-3 revert after reinstall absorbed a user hook exits 0" $?
[[ -f "$CHT3D/hooks.json" && $(has_cmd "$CHT3D/hooks.json" "/tools/user-added.sh") == yes && $(managed_count "$CHT3D/hooks.json" braind-session-start.sh) == 0 ]]; check "t2-3 absorbed user hook KEPT on revert (absence only when the remainder is ours alone)" $?

# ---------- b55f t2-4: ownership intent recorded BEFORE payload visibility ----------
# Craft the exact crash state (payload published, manifest/state not yet
# settled) and require recovery via the before-publish intent record.
craft_stage1_pending(){ # $1=home
  mkdir -p "$1/agents"; cp "$CODEX_DIR/agents/braind-agent.toml" "$1/agents/braind-agent.toml"
  python3 - "$1" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
home,root=sys.argv[1:3]
def sha(p): return hashlib.sha256(open(p,"rb").read()).hexdigest()
rel="agents/braind-agent.toml"
_st=os.lstat(os.path.join(home,rel))
doc={"files":{},"pending":{rel:{"sha256":sha(os.path.join(root,rel)),"prior_exists":False,"prior_sha256":None,"staged_file_id":[_st.st_dev,_st.st_ino]}}}
json.dump(doc,open(os.path.join(home,".braind-codex-manifest.json"),"w"),indent=2)
PY
}
CHT4="$TMP/cht4"; craft_stage1_pending "$CHT4"
CODEX_HOME="$CHT4" bash "$INSTALL" --uninstall --stage 1 >"$TMP/t4a.log" 2>&1; check "t2-4 stage1 revert after crash-before-manifest exits 0" $?
[[ ! -e "$CHT4/agents/braind-agent.toml" ]]; check "t2-4 revert removed the payload published before its manifest settled (intent record)" $?
CHT4B="$TMP/cht4b"; craft_stage1_pending "$CHT4B"
CODEX_HOME="$CHT4B" bash "$INSTALL" >"$TMP/t4b.log" 2>&1; check "t2-4 stage1 retry after crash-before-manifest exits 0" $?
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert "agents/braind-agent.toml" in d["files"] and not d.get("pending")' "$CHT4B/.braind-codex-manifest.json"; check "t2-4 retry adopted the pending payload into settled ownership" $?
CODEX_HOME="$CHT4B" bash "$INSTALL" --uninstall --stage 1 >/dev/null 2>&1
[[ ! -e "$CHT4B/agents/braind-agent.toml" ]]; check "t2-4 revert after retry removes the adopted agent" $?
craft_hooks_unsettled(){ # $1=home — hooks published (old-description bytes), state unsettled
  CODEX_HOME="$1" bash "$INSTALL" --hooks >/dev/null 2>&1
  python3 - "$1" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json")
d=json.load(open(hj)); d["description"]="older checkout description"; json.dump(d,open(hj,"w"),indent=2); open(hj,"a").write("\n")
cmd=[h["command"] for g in d["hooks"]["SessionStart"] for h in g["hooks"]][0]
_st=os.lstat(hj)
state={"version":2,"created_hooks_json":True,"installed_sha256":hashlib.sha256(open(hj,"rb").read()).hexdigest(),"intended_exists":True,"installed":[{"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd}],"settled":False,"prior_state":None,"prior_target_exists":False,"prior_target_sha256":None,"staged_target_id":[_st.st_dev,_st.st_ino]}
json.dump(state,open(os.path.join(home,".braind-codex-hooks-state.json"),"w"),indent=2)
PY
}
CHT4C="$TMP/cht4c"; craft_hooks_unsettled "$CHT4C"
CODEX_HOME="$CHT4C" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t4c.log" 2>&1; check "t2-4 hooks revert after crash-before-state-settle exits 0" $?
[[ ! -e "$CHT4C/hooks.json" ]]; check "t2-4 hooks revert recovered the intent record and restored absence" $?
CHT4D="$TMP/cht4d"; craft_hooks_unsettled "$CHT4D"
CODEX_HOME="$CHT4D" bash "$INSTALL" --hooks >"$TMP/t4d.log" 2>&1; check "t2-4 hooks retry after crash-before-state-settle exits 0" $?
[[ $(managed_count "$CHT4D/hooks.json" braind-session-start.sh) == 1 ]]; check "t2-4 hooks retry settled with exactly one managed entry" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is True and s.get("installed_sha256")' "$CHT4D/.braind-codex-hooks-state.json"; check "t2-4 hooks retry left a settled ownership record with the published digest" $?

# ---------- b55f t2-5: no original-backup name consumed by installed contents ----------
CHT5="$TMP/cht5"
CODEX_HOME="$CHT5" bash "$INSTALL" --hooks >/dev/null 2>&1
[[ ! -e "$CHT5/hooks.json.bak-braind-hooks" ]]; check "t2-5 install from absence minted no backup" $?
CODEX_HOME="$CHT5" bash "$INSTALL" --hooks >/dev/null 2>&1
[[ ! -e "$CHT5/hooks.json.bak-braind-hooks" ]]; check "t2-5 reinstall of an installer-created file minted no backup" $?
CODEX_HOME="$CHT5" bash "$INSTALL" --uninstall --stage 2 >/dev/null 2>&1
[[ ! -e "$CHT5/hooks.json" && ! -e "$CHT5/hooks.json.bak-braind-hooks" ]]; check "t2-5 revert from absence left NO backup holding installed hook contents" $?

# ---------- b55f t2-6: foreign trust indices preserved or re-review named ----------
grp_index(){ python3 - "$1" "$2" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
print(next((i for i,grp in enumerate(g) for h in grp.get("hooks",[]) if sys.argv[2] in h.get("command","")),-1))
PY
}
CHT6="$TMP/cht6"; mkdir -p "$CHT6"
cat > "$CHT6/hooks.json" <<'JSON'
{"hooks":{"SessionStart":[
 {"hooks":[]},
 {"hooks":[{"type":"command","command":"/tools/foreign.sh"}]}
]}}
JSON
CODEX_HOME="$CHT6" bash "$INSTALL" --hooks >/dev/null 2>&1
CODEX_HOME="$CHT6" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t6a.log" 2>&1
[[ $(grp_index "$CHT6/hooks.json" foreign.sh) == 1 ]]; check "t2-6 stage-2 revert kept the following foreign group at index 1 (empty slot retained)" $?
CHT6B="$TMP/cht6b"; mkdir -p "$CHT6B"
cat > "$CHT6B/hooks.json" <<'JSON'
{"hooks":{"SessionStart":[
 {"hooks":[{"type":"command","command":"\"/old/checkout/clients/codex/hooks/scripts/braind-session-start.sh\""}]},
 {"hooks":[{"type":"command","command":"\"/other/clients/codex/hooks/scripts/braind-session-start.sh\""}]},
 {"hooks":[{"type":"command","command":"/tools/foreign.sh"}]}
]}}
JSON
CODEX_HOME="$CHT6B" bash "$INSTALL" --hooks >"$TMP/t6b.log" 2>&1; RC6B=$?
[[ $RC6B -ne 0 && $(grp_index "$CHT6B/hooks.json" foreign.sh) == 2 && $(managed_count "$CHT6B/hooks.json" braind-session-start.sh) == 2 && ! -e "$CHT6B/.braind-codex-hooks-state.json" ]]; check "t2-6/9f8c-3 unrecorded duplicate previous-checkout groups REFUSED (no dedup by shape; both preserved, foreign at index 2, nothing recorded)" $?
CHT6C="$TMP/cht6c"
CODEX_HOME="$CHT6C" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT6C/hooks.json" <<'PYEOF'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"].append({"type":"command","command":"/tools/foreign-mixed.sh"})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PYEOF
CODEX_HOME="$CHT6C" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t6c.log" 2>&1
grep -q "foreign-mixed.sh" "$TMP/t6c.log" && grep -qi "re-review" "$TMP/t6c.log"; check "t2-6 unavoidable in-group index shift names the foreign hook and the /hooks re-review step" $?

# ---------- b55f t2-8: stable advisory lock; rollback state read under it ----------
CHT8="$TMP/cht8"
CODEX_HOME="$CHT8" bash "$INSTALL" --hooks >/dev/null 2>&1
LOCK8="$CHT8/hooks.json.braind-lock"; INO_BEFORE=$(stat -c %i "$LOCK8")
CODEX_HOME="$CHT8" bash "$INSTALL" --uninstall --stage 2 >/dev/null 2>&1
[[ ! -e "$CHT8/hooks.json" && -f "$LOCK8" && $(stat -c %i "$LOCK8") == "$INO_BEFORE" ]]; check "t2-8 revert restoring absence kept the SAME lock file/inode (never unlinked)" $?
CHT8B="$TMP/cht8b"
CODEX_HOME="$CHT8B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import fcntl,sys,time; f=open(sys.argv[1],"r+"); fcntl.flock(f,fcntl.LOCK_EX); print("held",flush=True); time.sleep(4)' "$CHT8B/hooks.json.braind-lock" >"$TMP/t8hold.log" 2>&1 &
HOLD=$!
for _ in $(seq 1 50); do grep -q held "$TMP/t8hold.log" && break; sleep 0.1; done
CODEX_HOME="$CHT8B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t8b.log" 2>&1 &
UPID=$!
sleep 1
printf '{"hooks":{}}\n' > "$CHT8B/hooks.json"; rm -f "$CHT8B/.braind-codex-hooks-state.json"
wait $HOLD; wait $UPID; URC=$?
[[ $URC -eq 0 && -f "$CHT8B/hooks.json" && $(cat "$CHT8B/hooks.json") == '{"hooks":{}}' ]]; check "t2-8 revert read rollback state AFTER acquiring the lock (concurrent replacement kept)" $?

# ---------- b55f t2-9: backup cleanup never deletes unrecorded files ----------
CHT9="$TMP/cht9"; mkdir -p "$CHT9"
printf '{"hooks":{}}\n' > "$CHT9/hooks.json"
printf 'user temp keep\n' > "$CHT9/.hooks.bak-braind-user.tmp"
CODEX_HOME="$CHT9" bash "$INSTALL" --hooks >"$TMP/t9.log" 2>&1; check "t2-9 merge beside a lookalike temp file exits 0" $?
[[ $(cat "$CHT9/.hooks.bak-braind-user.tmp" 2>/dev/null) == "user temp keep" ]]; check "t2-9 pre-existing .hooks.bak-braind-*.tmp lookalike NOT deleted by pattern" $?

# ---------- b55f t2-10: stage 1 agent is shipped, documented, asserted ----------
CHT10="$TMP/cht10"
CODEX_HOME="$CHT10" bash "$INSTALL" >"$TMP/t10.log" 2>&1
cmp -s "$CODEX_DIR/agents/braind-agent.toml" "$CHT10/agents/braind-agent.toml"; check "t2-10 stage 1 installs agents/braind-agent.toml byte-identical alongside the nine skills" $?
CODEX_HOME="$CHT10" bash "$INSTALL" --uninstall --stage 1 >/dev/null 2>&1
[[ ! -e "$CHT10/agents/braind-agent.toml" ]]; check "t2-10 stage-1 revert removes braind-agent.toml" $?
grep -q "braind-agent" "$CODEX_DIR/README.md" && ! grep -qi "does not ship yet" "$CODEX_DIR/README.md"; check "t2-10 README names the shipped braind-agent (no stale not-yet wording)" $?
bash "$INSTALL" --help >"$TMP/t10help.log" 2>&1
grep -q "braind-agent" "$TMP/t10help.log" && ! grep -qi "none ship yet" "$TMP/t10help.log"; check "t2-10 installer help names the shipped braind-agent (no stale none-yet wording)" $?

# ---------- b55f t3-1: reinstall must not claim user-authored edits ----------
# (a) description-only edit to an installer-created file, then reinstall
CHV1="$TMP/chv1"
CODEX_HOME="$CHV1" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["description"]="user description xyz"; json.dump(s,open(p,"w"),indent=2)' "$CHV1/hooks.json"
CODEX_HOME="$CHV1" bash "$INSTALL" --hooks >"$TMP/v1a.log" 2>&1; check "t3-1 reinstall after description-only user edit exits 0" $?
CODEX_HOME="$CHV1" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v1b.log" 2>&1; check "t3-1 revert after that reinstall exits 0" $?
[[ -f "$CHV1/hooks.json" ]]; check "t3-1 description-edited hooks.json NOT deleted on revert" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("description"))' "$CHV1/hooks.json" 2>/dev/null) == "user description xyz" && $(managed_count "$CHV1/hooks.json" braind-session-start.sh) == 0 ]]; check "t3-1 user description kept, managed entry removed" $?
# (b) empty foreign matcher group added, then reinstall
CHV1B="$TMP/chv1b"
CODEX_HOME="$CHV1B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["Stop"]=[{"matcher":"user-stop","hooks":[]}]; json.dump(s,open(p,"w"),indent=2)' "$CHV1B/hooks.json"
CODEX_HOME="$CHV1B" bash "$INSTALL" --hooks >/dev/null 2>&1
CODEX_HOME="$CHV1B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v1c.log" 2>&1; check "t3-1 revert after reinstall absorbed an empty foreign group exits 0" $?
[[ -f "$CHV1B/hooks.json" ]]; check "t3-1 hooks.json with empty foreign Stop group NOT deleted on revert" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s["hooks"]["Stop"]==[{"matcher":"user-stop","hooks":[]}], s' "$CHV1B/hooks.json" 2>/dev/null; check "t3-1 empty foreign matcher group kept byte-for-value" $?

# ---------- b55f t3-2: stage 1 serialized from manifest load to settle ----------
CHV2="$TMP/chv2"; mkdir -p "$CHV2"; : > "$CHV2/.braind-codex-manifest.lock"
python3 -c 'import fcntl,sys,time; f=open(sys.argv[1],"a+"); fcntl.flock(f,fcntl.LOCK_EX); print("held",flush=True); time.sleep(4)' "$CHV2/.braind-codex-manifest.lock" >"$TMP/v2hold.log" 2>&1 &
HOLDV2=$!
for _ in $(seq 1 50); do grep -q held "$TMP/v2hold.log" && break; sleep 0.1; done
CODEX_HOME="$CHV2" bash "$INSTALL" >"$TMP/v2a.log" 2>&1 &
IPIDV2=$!
sleep 1
[[ ! -e "$CHV2/skills/learn/SKILL.md" && ! -e "$CHV2/.braind-codex-manifest.json" ]]; check "t3-2 stage1 install waits on the home manifest lock (nothing published while held)" $?
wait $HOLDV2; wait $IPIDV2; IRCV2=$?
[[ $IRCV2 -eq 0 && -f "$CHV2/skills/learn/SKILL.md" ]]; check "t3-2 stage1 install completes after the lock is released" $?
CHV2B="$TMP/chv2b"
CODEX_HOME="$CHV2B" bash "$INSTALL" >"$TMP/v2b1.log" 2>&1 & P2A=$!
CODEX_HOME="$CHV2B" bash "$INSTALL" >"$TMP/v2b2.log" 2>&1 & P2B=$!
wait $P2A; RCA=$?; wait $P2B; RCB=$?
[[ $RCA -eq 0 && $RCB -eq 0 ]]; check "t3-2 two concurrent stage1 installs both exit 0" $?
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert len(d.get("files",{}))==10, sorted(d.get("files",{}))' "$CHV2B/.braind-codex-manifest.json" 2>/dev/null; check "t3-2 concurrent installs left a COMPLETE manifest (9 skills + agent, no lost entries)" $?
CODEX_HOME="$CHV2B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/v2c.log" 2>&1
GONE=0; for s in $SKILLS; do [[ ! -e "$CHV2B/skills/$s/SKILL.md" ]] || GONE=1; done; [[ ! -e "$CHV2B/agents/braind-agent.toml" ]] || GONE=1
check "t3-2 revert after concurrent installs removed every installed file" $GONE

# ---------- b55f t3-3: lock paths never create through a symlink ----------
CHV3="$TMP/chv3"; mkdir -p "$CHV3"
ln -s "$CHV3/AGENTS.md" "$CHV3/hooks.json.braind-lock"
CODEX_HOME="$CHV3" bash "$INSTALL" --hooks >"$TMP/v3a.log" 2>&1; [[ $? -ne 0 ]]; check "t3-3 dangling hook-lock symlink refused on install" $?
[[ ! -e "$CHV3/AGENTS.md" ]]; check "t3-3 hook lock created NO AGENTS.md through the dangling symlink" $?
[[ -L "$CHV3/hooks.json.braind-lock" ]]; check "t3-3 hook-lock symlink itself preserved" $?
[[ ! -e "$CHV3/skills/learn/SKILL.md" ]]; check "t3-3 refusal happened BEFORE stage 1 published (combined install)" $?
CHV3B="$TMP/chv3b"; mkdir -p "$CHV3B"; printf '{"hooks":{}}\n' > "$CHV3B/hooks.json"
ln -s "$CHV3B/AGENTS.md" "$CHV3B/hooks.json.braind-lock"
CODEX_HOME="$CHV3B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v3b.log" 2>&1; [[ $? -ne 0 ]]; check "t3-3 dangling hook-lock symlink refused on UNINSTALL too" $?
[[ ! -e "$CHV3B/AGENTS.md" && $(cat "$CHV3B/hooks.json") == '{"hooks":{}}' ]]; check "t3-3 refused uninstall created no AGENTS.md and left hooks.json untouched" $?
CHV3C="$TMP/chv3c"; mkdir -p "$CHV3C"
ln -s "$CHV3C/AGENTS.md" "$CHV3C/.braind-codex-manifest.lock"
CODEX_HOME="$CHV3C" bash "$INSTALL" >"$TMP/v3c.log" 2>&1; [[ $? -ne 0 ]]; check "t3-3 dangling stage1-lock symlink refused" $?
[[ ! -e "$CHV3C/AGENTS.md" ]]; check "t3-3 stage1 lock created NO AGENTS.md through the dangling symlink" $?

# ---------- b55f t3-4: ownership records validated whole ----------
CHV4="$TMP/chv4"
CODEX_HOME="$CHV4" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHV4" <<'PY'
import json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
s=json.load(open(hj)); s["hooks"]["Stop"]=[{"hooks":[{"type":"command","command":"/tools/foreign-stop.sh"}]}]; json.dump(s,open(hj,"w"),indent=2)
st=json.load(open(sp)); st["installed"]=[{"script":"braind-session-start.sh","stage":"2","event":"Stop","command":"/tools/foreign-stop.sh"}]; json.dump(st,open(sp,"w"),indent=2)
PY
SUMV4=$(sha256sum "$CHV4/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHV4" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v4a.log" 2>&1; [[ $? -ne 0 ]]; check "t3-4 record naming SessionStart script but a foreign Stop command is REFUSED" $?
[[ $(sha256sum "$CHV4/hooks.json" | cut -d' ' -f1) == "$SUMV4" && $(has_cmd "$CHV4/hooks.json" "foreign-stop.sh") == yes ]]; check "t3-4 refusal left hooks.json untouched and the foreign hook in place" $?
CHV4B="$TMP/chv4b"
CODEX_HOME="$CHV4B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHV4B" <<'PY'
import copy,json,os,sys
sp=os.path.join(sys.argv[1],".braind-codex-hooks-state.json"); st=json.load(open(sp))
prior=copy.deepcopy(st); prior["installed"]=[{"script":"braind-session-start.sh","stage":"3","event":"Stop","command":"/tools/foreign-stop.sh"}]; prior["settled"]=True; prior["prior_state"]=None
st["settled"]=False; st["prior_state"]=prior; json.dump(st,open(sp,"w"),indent=2)
PY
SUMV4B=$(sha256sum "$CHV4B/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHV4B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v4b.log" 2>&1; [[ $? -ne 0 ]]; check "t3-4 inconsistent record inside a pending prior_state is REFUSED" $?
[[ $(sha256sum "$CHV4B/hooks.json" | cut -d' ' -f1) == "$SUMV4B" ]]; check "t3-4 pending-record refusal mutated nothing" $?

# ---------- b55f t3-5: absent target retires the creation marker ----------
CHV5="$TMP/chv5"
CODEX_HOME="$CHV5" bash "$INSTALL" --hooks >/dev/null 2>&1
rm "$CHV5/hooks.json"
CODEX_HOME="$CHV5" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v5a.log" 2>&1; check "t3-5 stage2 uninstall with hooks.json already absent exits 0" $?
[[ ! -e "$CHV5/.braind-codex-hooks-state.json" ]]; check "t3-5 absent-target uninstall RETIRED the settled ownership record" $?
printf '{"description":"new user config","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/new-user.sh"}]}]}}\n' > "$CHV5/hooks.json"
SUMV5=$(sha256sum "$CHV5/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHV5" bash "$INSTALL" --hooks >"$TMP/v5b.log" 2>&1; check "t3-5 install over the later user configuration exits 0" $?
[[ -f "$CHV5/hooks.json.bak-braind-hooks" && $(sha256sum "$CHV5/hooks.json.bak-braind-hooks" | cut -d' ' -f1) == "$SUMV5" ]]; check "t3-5 later user configuration got its first pre-hooks backup (stale marker did not suppress it)" $?

# ---------- b55f t3-6: actual v1 (07414d0) cross-version rollback ----------
mklegacy(){ # $1=home $2=description-mode(pristine|changed)
  mkdir -p "$1"
  python3 - "$1" "$CODEX_DIR" "$2" <<'PY'
import json,os,shlex,sys
home,root,mode=sys.argv[1:4]
DESC="braind Codex hooks — install as $CODEX_HOME/hooks.json (or a trusted repo .codex/hooks.json); $BRAIND_REPO in the command names the braind checkout root and must be replaced with the shell-quoted absolute script path (checkout paths may contain spaces/$/quotes). This hooks.json is the ONE canonical form: Codex treats hooks.json and an inline [hooks] TOML table as equivalent, and having BOTH makes every hook fire twice (C1 probe, codex-cli 0.171.0) — never ship both. HOOK TRUST: non-managed hooks are silently SKIPPED until the user reviews and trusts the hook definition via /hooks; trust persists a per-hook hash of the definition (editing the script does not invalidate it, editing this definition does). Until that review this hook does not fire at all — NEVER use --dangerously-bypass-hook-trust for live use; it is for scratch probes only, and the live trust step is the user's own /hooks review. SessionStart additionalContext delivery verified against Codex 0.171.0 fired output (developer hooks.additional_context items in rollouts; salience 3/3 hook-only codewords in the C1 scratch probe — claim effectiveness only at that measured rate). No PreCompact/PostCompact hooks: Codex gives them no additionalContext channel. SessionStart sources startup and compact fired in scratch; resume is documented and handled identically to startup by the script, not fired-proven in scratch; compact gets a distinct re-injection pointer from the script."
if mode=="changed": DESC="user changed this description"
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]},"description":DESC}
with open(os.path.join(home,"hooks.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump({"created_hooks_json":True},f); f.write("\n")
PY
}
CHV6="$TMP/chv6"; mklegacy "$CHV6" pristine
CODEX_HOME="$CHV6" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v6a.log" 2>&1; check "t3-6 current revert of pristine 07414d0 v1 output exits 0" $?
[[ ! -e "$CHV6/hooks.json" ]]; check "t3-6 pristine legacy v1 hooks.json removed (absence restored, actual v1 marker+bytes)" $?
CHV6B="$TMP/chv6b"; mklegacy "$CHV6B" changed
CODEX_HOME="$CHV6B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/v6b.log" 2>&1; check "t3-6 current revert of non-pristine legacy output exits 0" $?
[[ -f "$CHV6B/hooks.json" ]]; check "t3-6 non-pristine legacy hooks.json PRESERVED (ownership unprovable)" $?
grep -qi "legacy" "$TMP/v6b.log" && grep -qi "preserved\|kept\|limitation" "$TMP/v6b.log"; check "t3-6 legacy rollback limitation explicitly reported" $?

# ---------- b55f t3-7: stage2 cycles do not accumulate empty groups ----------
grp_count(){ python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))["hooks"]["SessionStart"]))' "$1"; }
CHV7="$TMP/chv7"; mkdir -p "$CHV7"
printf '{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/foreign-cycle.sh"}]}]}}\n' > "$CHV7/hooks.json"
CYC_OK=0
for i in 1 2 3; do
  CODEX_HOME="$CHV7" bash "$INSTALL" --hooks >/dev/null 2>&1 || CYC_OK=1
  [[ $(grp_count "$CHV7/hooks.json") == 2 && $(grp_index "$CHV7/hooks.json" foreign-cycle.sh) == 0 && $(grp_index "$CHV7/hooks.json" braind-session-start.sh) == 1 ]] || CYC_OK=1
  CODEX_HOME="$CHV7" bash "$INSTALL" --uninstall --stage 2 >/dev/null 2>&1 || CYC_OK=1
  [[ $(grp_count "$CHV7/hooks.json") == 1 && $(grp_index "$CHV7/hooks.json" foreign-cycle.sh) == 0 ]] || CYC_OK=1
done
check "t3-7 repeated install/revert cycles keep 1 foreign group (no empty-group accumulation)" $CYC_OK

# ---------- b55f t3-8: sentinel requires braind developer hook delivery ----------
SENT_LINE=$(extract_sentinel "$TMP/s2.log")
[[ "$SENT_LINE" == *response_item* && "$SENT_LINE" == *developer* && "$SENT_LINE" == *content_item_kinds* ]]; check "t3-8 printed verify keys on a developer response_item and its content_item_kinds" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=foreignmeta run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "t3-8 printed verify FAILS when braind strings sit only in unrelated metadata beside a codeword hook" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=toolcopy run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "t3-8 printed verify FAILS for a tool-result embedding a copied hook record" $?
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=wrongslot run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "t3-8 printed verify FAILS when the pointer text is not the content item the hook kind names" $?

# ---------- b55f t5-1: edited v1 upgraded before revert is never deletable ----------
CHW1="$TMP/chw1"; mklegacy "$CHW1" changed
CODEX_HOME="$CHW1" bash "$INSTALL" --hooks >"$TMP/w1a.log" 2>&1; check "t5-1 upgrade of an edited v1 hooks.json exits 0" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("created_hooks_json") is False, s' "$CHW1/.braind-codex-hooks-state.json" 2>/dev/null; check "t5-1 upgrade did NOT carry creation ownership over edited v1 bytes (record says created=false)" $?
CODEX_HOME="$CHW1" bash "$INSTALL" --uninstall --stage 2 >"$TMP/w1b.log" 2>&1; check "t5-1 revert after that upgrade exits 0" $?
[[ -f "$CHW1/hooks.json" && $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("description"))' "$CHW1/hooks.json" 2>/dev/null) == "user changed this description" && $(managed_count "$CHW1/hooks.json" braind-session-start.sh) == 0 ]]; check "t5-1 edited-v1-then-upgraded hooks.json PRESERVED on revert (managed entry removed only)" $?
CHW1B="$TMP/chw1b"; mklegacy "$CHW1B" pristine
CODEX_HOME="$CHW1B" bash "$INSTALL" --hooks >"$TMP/w1c.log" 2>&1; check "t5-1 upgrade of pristine v1 output exits 0" $?
CODEX_HOME="$CHW1B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/w1d.log" 2>&1
[[ ! -e "$CHW1B/hooks.json" ]]; check "t5-1 pristine v1 upgraded then reverted still restores absence (provably pristine only)" $?

# ---------- b55f t5-2 / 9f8c-2: a user-edited group matcher is never claimed or emptied ----------
CHW2="$TMP/chw2"
CODEX_HOME="$CHW2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"][0]["matcher"]="startup"; json.dump(s,open(p,"w"),indent=2)' "$CHW2/hooks.json"
SUMW2=$(sha256sum "$CHW2/hooks.json" | cut -d' ' -f1); SUMW2S=$(sha256sum "$CHW2/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHW2" bash "$INSTALL" --hooks >"$TMP/w2a.log" 2>&1; [[ $? -ne 0 ]]; check "t5-2/9f8c-2 reinstall REFUSED after user added a matcher to the installer group (complete registration no longer matches the record)" $?
[[ $(sha256sum "$CHW2/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMW2S" ]]; check "t5-2/9f8c-2 refusal left the ownership record byte-identical (no group re-claimed or relinquished silently)" $?
CODEX_HOME="$CHW2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/w2b.log" 2>&1; [[ $? -ne 0 ]]; check "t5-2/9f8c-2 revert REFUSED over the edited group" $?
[[ $(sha256sum "$CHW2/hooks.json" | cut -d' ' -f1) == "$SUMW2" && $(managed_count "$CHW2/hooks.json" braind-session-start.sh) == 1 ]]; check "t5-2/9f8c-2 user-matcher group and its hook PRESERVED byte-identical (not emptied on a lone command match)" $?

# ---------- b55f t5-3: reinstall never removes an unrecorded other-event registration ----------
CHW3="$TMP/chw3"
CODEX_HOME="$CHW3" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]; s["hooks"]["Stop"]=[{"hooks":[{"type":"command","command":cmd}]}]; json.dump(s,open(p,"w"),indent=2)' "$CHW3/hooks.json"
CODEX_HOME="$CHW3" bash "$INSTALL" --hooks >"$TMP/w3a.log" 2>&1; check "t5-3 reinstall beside an unrecorded Stop registration of the same script path exits 0" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert len(s["hooks"].get("Stop",[]))==1 and "braind-session-start.sh" in s["hooks"]["Stop"][0]["hooks"][0]["command"], s' "$CHW3/hooks.json" 2>/dev/null; check "t5-3 unrecorded Stop registration (same literal path) SURVIVED the SessionStart reinstall" $?
[[ $(managed_count "$CHW3/hooks.json" braind-session-start.sh) == 2 ]]; check "t5-3 recorded SessionStart entry refreshed, user Stop copy left exactly as authored" $?
CHW3B="$TMP/chw3b"; mkdir -p "$CHW3B"
printf '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"\\"/old/checkout/clients/codex/hooks/scripts/braind-session-start.sh\\""}]}]}}\n' > "$CHW3B/hooks.json"
CODEX_HOME="$CHW3B" bash "$INSTALL" --hooks >"$TMP/w3b.log" 2>&1; check "t5-3 first-ever install beside a Stop-registered SessionStart script exits 0" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert "/old/checkout/" in s["hooks"]["Stop"][0]["hooks"][0]["command"], s' "$CHW3B/hooks.json" 2>/dev/null; check "t5-3 first-install path fallback also confined to the script's own event (Stop entry kept)" $?

# ---------- b55f t5-4: combined install vs full uninstall serializes ----------
RACEBIN="$TMP/racebin"; mkdir -p "$RACEBIN"
REAL_PY3=$(command -v python3)
cat > "$RACEBIN/python3" <<'SH'
#!/usr/bin/env bash
if [[ "${RACE_DELAY_MERGE:-0}" == 1 && "${2:-}" == "install" && "${3:-}" == */hooks/hooks.json ]]; then
  [[ -n "${RACE_MARKER:-}" ]] && : > "$RACE_MARKER"
  sleep 3
fi
exec "$REAL_PYTHON3_BIN" "$@"
SH
chmod +x "$RACEBIN/python3"
CHW4="$TMP/chw4"; rm -f "$TMP/race-marker"
RACE_DELAY_MERGE=1 RACE_MARKER="$TMP/race-marker" REAL_PYTHON3_BIN="$REAL_PY3" PATH="$RACEBIN:$PATH" CODEX_HOME="$CHW4" bash "$INSTALL" --hooks >"$TMP/w4a.log" 2>&1 &
IPIDW4=$!
for _ in $(seq 1 100); do [[ -e "$TMP/race-marker" ]] && break; sleep 0.1; done
[[ -e "$TMP/race-marker" ]]; check "t5-4 combined install reached the between-phases point (stage 1 published, hooks merge delayed)" $?
REAL_PYTHON3_BIN="$REAL_PY3" PATH="$RACEBIN:$PATH" CODEX_HOME="$CHW4" bash "$INSTALL" --uninstall >"$TMP/w4b.log" 2>&1 &
UPIDW4=$!
wait $IPIDW4; IRCW4=$?; wait $UPIDW4; URCW4=$?
[[ $IRCW4 -eq 0 && $URCW4 -eq 0 ]]; check "t5-4 racing combined install and full uninstall both exit 0 (install=$IRCW4 uninstall=$URCW4)" $?
[[ ! -e "$CHW4/hooks.json" && ! -e "$CHW4/skills/learn/SKILL.md" && ! -e "$CHW4/.braind-codex-manifest.json" && ! -e "$CHW4/.braind-codex-hooks-state.json" ]]; check "t5-4 final state is a serial outcome (uninstall ran after the whole install: no hooks-only residue)" $?

# the common lock is the home DIRECTORY descriptor (b55f t6-5): a
# stray .braind-codex-home.lock name is never opened at all, so even
# a dangling symlink there cannot create its target
CHW4B="$TMP/chw4b"; mkdir -p "$CHW4B"
ln -s "$CHW4B/AGENTS.md" "$CHW4B/.braind-codex-home.lock"
CODEX_HOME="$CHW4B" bash "$INSTALL" --hooks >"$TMP/w4c.log" 2>&1; check "t5-4/t6-5 combined install beside a dangling former home-lock symlink exits 0 (never opened)" $?
[[ ! -e "$CHW4B/AGENTS.md" && -f "$CHW4B/skills/learn/SKILL.md" && -f "$CHW4B/hooks.json" ]]; check "t5-4/t6-5 install created no AGENTS.md through the dangling symlink and published normally" $?
CODEX_HOME="$CHW4B" bash "$INSTALL" --uninstall >"$TMP/w4d.log" 2>&1; check "t5-4/t6-5 full uninstall beside the dangling symlink exits 0" $?
[[ ! -e "$CHW4B/AGENTS.md" && -L "$CHW4B/.braind-codex-home.lock" && ! -e "$CHW4B/hooks.json" ]]; check "t5-4/t6-5 uninstall created no AGENTS.md, preserved the symlink, removed the install" $?
# single-stage commands serialize on the same home lock (the home
# directory descriptor itself, held here via an independent open)
CHW4C="$TMP/chw4c"; mkdir -p "$CHW4C"
python3 -c 'import fcntl,os,sys,time; fd=os.open(sys.argv[1],os.O_RDONLY); fcntl.flock(fd,fcntl.LOCK_EX); print("held",flush=True); time.sleep(3)' "$CHW4C" >"$TMP/w4hold.log" 2>&1 &
HOLDW4=$!
for _ in $(seq 1 50); do grep -q held "$TMP/w4hold.log" && break; sleep 0.1; done
CODEX_HOME="$CHW4C" bash "$INSTALL" >"$TMP/w4e.log" 2>&1 &
IPIDW4C=$!
sleep 1
[[ ! -e "$CHW4C/skills/learn/SKILL.md" && ! -e "$CHW4C/.braind-codex-manifest.json" ]]; check "t5-4 stage1-only install waits on the common home lock (nothing published while held)" $?
wait $HOLDW4; wait $IPIDW4C; IRCW4C=$?
[[ $IRCW4C -eq 0 && -f "$CHW4C/skills/learn/SKILL.md" ]]; check "t5-4 stage1-only install completes after the home lock is released" $?

# ---------- b55f t5-5: sentinel rejects unrelated text in the right slot ----------
FAKE_SEED_OLD=0 FAKE_MKTEMP_FAIL=0 FAKE_FIRE=unrelated run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "t5-5 printed verify FAILS for unrelated text containing both old substrings in the correct content slot" $?

# ---------- b55f t6-1: relocation must not duplicate then delete a user hook ----------
# Record names checkout A's command; the user already updated
# hooks.json to checkout B's command. Reinstall from B must refuse
# the ambiguous merge (never claim or duplicate the user-supplied
# registration), leaving file + record byte-identical.
COB="$TMP/cobcheckout"; mkdir -p "$COB/clients"; cp -r "$CODEX_DIR" "$COB/clients/codex"
CHX1="$TMP/chx1"
CODEX_HOME="$CHX1" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHX1/hooks.json" "$COB" <<'PY'
import json,os,shlex,sys
p,repo=sys.argv[1:3]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"][0]["command"]=shlex.quote(os.path.join(repo,"clients/codex/hooks/scripts/braind-session-start.sh"))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMX1=$(sha256sum "$CHX1/hooks.json" | cut -d' ' -f1); SUMX1S=$(sha256sum "$CHX1/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHX1" bash "$COB/clients/codex/install.sh" --hooks >"$TMP/x1a.log" 2>&1; [[ $? -ne 0 ]]; check "t6-1 reinstall from a moved checkout whose command the user already registered is REFUSED (ambiguous ownership)" $?
[[ $(sha256sum "$CHX1/hooks.json" | cut -d' ' -f1) == "$SUMX1" && $(sha256sum "$CHX1/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMX1S" ]]; check "t6-1 refusal left hooks.json and the ownership record byte-identical (no duplicate published)" $?
[[ $(managed_count "$CHX1/hooks.json" braind-session-start.sh) == 1 ]]; check "t6-1 exactly one (user-supplied) registration remains, not two" $?
CODEX_HOME="$CHX1" bash "$COB/clients/codex/install.sh" --uninstall --stage 2 >"$TMP/x1b.log" 2>&1; check "t6-1 revert after the refused relocation exits 0" $?
[[ $(managed_count "$CHX1/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHX1/hooks.json" "$COB/clients/codex/hooks/scripts/braind-session-start.sh") == yes ]]; check "t6-1 revert PRESERVED the user-supplied moved-checkout registration (record covered only the old path)" $?
# one recorded entry owns at most ONE occurrence: a user-duplicated
# copy of the recorded command must survive revert
CHX1B="$TMP/chx1b"
CODEX_HOME="$CHX1B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import copy,json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].append(copy.deepcopy(s["hooks"]["SessionStart"][0])); json.dump(s,open(p,"w"),indent=2)' "$CHX1B/hooks.json"
CODEX_HOME="$CHX1B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/x1c.log" 2>&1; [[ $? -ne 0 ]]; check "t6-1/9f8c-5 revert beside a user-duplicated recorded command REFUSED (two exact occurrences, none identifiable)" $?
[[ $(managed_count "$CHX1B/hooks.json" braind-session-start.sh) == 2 ]]; check "t6-1/9f8c-5 refusal preserved BOTH occurrences (never first-wins)" $?

# ---------- b55f t6-2: interrupted pristine-v1 rollback retries truly ----------
# Craft the intent record a stage-2 revert of pristine v1 output
# publishes BEFORE unlinking hooks.json, with the payload never
# landed. The pending prior state must carry the legacy
# discriminator so recovery restores v1 ownership semantics and the
# retry actually removes the hook (no false success).
CHX2="$TMP/chx2"; mklegacy "$CHX2" pristine
python3 - "$CHX2" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json")
cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
prior={"version":2,"created_hooks_json":True,"installed_sha256":None,"intended_exists":True,"installed":[],"settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":None,"legacy_v1":True,"backup_owed":False}
intent={"version":2,"created_hooks_json":True,"installed_sha256":None,"intended_exists":False,"installed":[],"settled":False,"prior_state":prior,"prior_target_exists":True,"prior_target_sha256":cur,"legacy_v1":False,"backup_owed":False}
json.dump(intent,open(os.path.join(home,".braind-codex-hooks-state.json"),"w"),indent=2)
PY
CODEX_HOME="$CHX2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/x2a.log" 2>&1; check "t6-2 retry of an interrupted pristine-v1 rollback exits 0" $?
[[ ! -e "$CHX2/hooks.json" ]]; check "t6-2 retry actually removed the legacy hook (absence restored, no false success)" $?

# ---------- b55f t6-3: byte-identical legacy upgrade still owes first backup ----------
CHX3="$TMP/chx3"; mklegacy "$CHX3" changed
SUMX3=$(sha256sum "$CHX3/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHX3" bash "$INSTALL" --hooks >"$TMP/x3a.log" 2>&1; check "t6-3 byte-identical upgrade of edited v1 bytes exits 0" $?
[[ $(sha256sum "$CHX3/hooks.json" | cut -d' ' -f1) == "$SUMX3" ]]; check "t6-3 upgrade left the user-edited bytes untouched (only observed them)" $?
[[ ! -e "$CHX3/hooks.json.bak-braind-hooks" ]]; check "t6-3 unchanged upgrade minted no backup" $?
CODEX_HOME="$CHX3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/x3b.log" 2>&1; check "t6-3 modifying revert after that upgrade exits 0" $?
[[ -f "$CHX3/hooks.json.bak-braind-hooks" && $(sha256sum "$CHX3/hooks.json.bak-braind-hooks" | cut -d' ' -f1) == "$SUMX3" ]]; check "t6-3 first MODIFYING operation minted the owed backup == exact pre-revert bytes" $?
[[ -f "$CHX3/hooks.json" && $(managed_count "$CHX3/hooks.json" braind-session-start.sh) == 0 ]]; check "t6-3 revert kept the user file with the managed entry removed" $?

# ---------- b55f t6-4: absent-home uninstall is terminal, before any phase ----------
RACEBIN2="$TMP/racebin2"; mkdir -p "$RACEBIN2"
cat > "$RACEBIN2/python3" <<'SH'
#!/usr/bin/env bash
if [[ "${RACE_DELAY_STAGE1_UNINSTALL:-0}" == 1 && "${2:-}" == "uninstall" && "${3:-}" != */hooks/hooks.json ]]; then
  [[ -n "${RACE_MARKER:-}" ]] && : > "$RACE_MARKER"
  sleep 4
fi
exec "$REAL_PYTHON3_BIN" "$@"
SH
chmod +x "$RACEBIN2/python3"
CHX4="$TMP/chx4"; rm -f "$TMP/race2-marker"
RACE_DELAY_STAGE1_UNINSTALL=1 RACE_MARKER="$TMP/race2-marker" REAL_PYTHON3_BIN="$REAL_PY3" PATH="$RACEBIN2:$PATH" CODEX_HOME="$CHX4" bash "$INSTALL" --uninstall >"$TMP/x4a.log" 2>&1 &
UPIDX4=$!
for _ in $(seq 1 50); do [[ -e "$TMP/race2-marker" ]] && break; kill -0 $UPIDX4 2>/dev/null || break; sleep 0.1; done
CODEX_HOME="$CHX4" bash "$INSTALL" --hooks >"$TMP/x4b.log" 2>&1; IRCX4=$?
wait $UPIDX4; URCX4=$?
[[ $IRCX4 -eq 0 && $URCX4 -eq 0 ]]; check "t6-4 absent-start uninstall racing a first install: both exit 0 (install=$IRCX4 uninstall=$URCX4)" $?
BOTH=1; { [[ -f "$CHX4/hooks.json" && -f "$CHX4/skills/learn/SKILL.md" ]] || { [[ ! -e "$CHX4/hooks.json" && ! -e "$CHX4/skills/learn/SKILL.md" ]]; }; } && BOTH=0
check "t6-4 final state is a SERIAL outcome (fully installed or fully removed, never hooks-only)" $BOTH
# a home path that exists but is unusable still refuses, any stage
CHX4B="$TMP/chx4b"; printf 'not a directory\n' > "$CHX4B"
CODEX_HOME="$CHX4B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/x4c.log" 2>&1; [[ $? -ne 0 ]]; check "t6-4 stage-2 uninstall against a regular-file CODEX_HOME is REFUSED (not an absent-home no-op)" $?
[[ $(cat "$CHX4B") == "not a directory" ]]; check "t6-4 refused file-home uninstall left the file byte-identical" $?

# ---------- b55f t6-5: common lock never aliases a phase lock ----------
# The old home-lock FILE hardlinked to the manifest lock inode made
# the stage-1 child wait forever on a lock its parent already held.
# The common lock is now the home directory descriptor (root
# installer pattern), which no regular-file hardlink can alias.
CHX5="$TMP/chx5"; mkdir -p "$CHX5"; : > "$CHX5/.braind-codex-manifest.lock"
ln "$CHX5/.braind-codex-manifest.lock" "$CHX5/.braind-codex-home.lock"
timeout 20 bash -c "CODEX_HOME='$CHX5' bash '$INSTALL' --hooks" >"$TMP/x5a.log" 2>&1; RCX5=$?
[[ $RCX5 -eq 0 ]]; check "t6-5 install with home.lock hardlinked to the manifest lock completes without hanging (rc=$RCX5)" $?
[[ -f "$CHX5/hooks.json" && -f "$CHX5/skills/learn/SKILL.md" ]]; check "t6-5 hardlink-alias install published skills and hooks" $?

# ---------- b55f t6-6: install works without the flock executable ----------
NOFLOCKBIN="$TMP/noflockbin"; mkdir -p "$NOFLOCKBIN"
for c in bash python3 mkdir grep cat dirname; do ln -s "$(command -v $c)" "$NOFLOCKBIN/$c"; done
CHX6="$TMP/chx6"
PATH="$NOFLOCKBIN" CODEX_HOME="$CHX6" bash "$INSTALL" --hooks >"$TMP/x6a.log" 2>&1; check "t6-6 install --hooks exits 0 with NO flock executable on PATH (python fcntl fallback)" $?
[[ -f "$CHX6/hooks.json" && -f "$CHX6/skills/learn/SKILL.md" ]]; check "t6-6 no-flock install published skills and hooks" $?
PATH="$NOFLOCKBIN" CODEX_HOME="$CHX6" bash "$INSTALL" --uninstall --stage 2 >"$TMP/x6b.log" 2>&1; check "t6-6 stage-2 revert also works without the flock executable" $?
[[ ! -e "$CHX6/hooks.json" ]]; check "t6-6 no-flock revert restored hooks.json absence" $?

# ---------- b55f t7-1: a SECOND uninstall must not delete the relocated hook ----------
# The t6-1 stage-2 rollback preserved checkout B's user registration
# but deleted the ownership record, so a later full uninstall fell
# back to literal path shape and deleted a hook the installer had
# already identified as user-owned. Protection must survive.
CHY1="$TMP/chy1"
CODEX_HOME="$CHY1" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHY1/hooks.json" "$COB" <<'PY'
import json,os,shlex,sys
p,repo=sys.argv[1:3]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"][0]["command"]=shlex.quote(os.path.join(repo,"clients/codex/hooks/scripts/braind-session-start.sh"))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHY1" bash "$COB/clients/codex/install.sh" --hooks >"$TMP/y1a.log" 2>&1; [[ $? -ne 0 ]]; check "t7-1 relocated reinstall from B still refused" $?
CODEX_HOME="$CHY1" bash "$COB/clients/codex/install.sh" --uninstall --stage 2 >"$TMP/y1b.log" 2>&1; check "t7-1 first (stage-2) rollback exits 0" $?
[[ $(managed_count "$CHY1/hooks.json" braind-session-start.sh) == 1 ]]; check "t7-1 first rollback preserved B's user registration" $?
CODEX_HOME="$CHY1" bash "$COB/clients/codex/install.sh" --uninstall >"$TMP/y1c.log" 2>&1; check "t7-1 SECOND (full) uninstall exits 0" $?
[[ $(managed_count "$CHY1/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHY1/hooks.json" "$COB/clients/codex/hooks/scripts/braind-session-start.sh") == yes ]]; check "t7-1 second uninstall PRESERVED the relocated user hook (no destructive path fallback after the record retired)" $?
CODEX_HOME="$CHY1" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y1d.log" 2>&1
[[ $(managed_count "$CHY1/hooks.json" braind-session-start.sh) == 1 ]]; check "t7-1 third uninstall (other checkout) still preserved it" $?
python3 - "$CHY1/.braind-codex-hooks-state.json" "$COB" <<'PY'
import json,os,sys
s=json.load(open(sys.argv[1])); want=os.path.join(sys.argv[2],"clients/codex/hooks/scripts/braind-session-start.sh")
assert any(want in e.get("command","") for e in s.get("protected",[])), s
assert not s.get("installed"), s
PY
check "t7-1 a protective record naming B's registration as NOT owned survives the rollbacks" $?
# an exact user duplicate beside the owned group: neither revert
# may guess which copy is the recorded one (9f8c-5 supersedes the
# old one-occurrence-removal exception), so both refuse and keep both
CHY1B="$TMP/chy1b"
CODEX_HOME="$CHY1B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import copy,json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].append(copy.deepcopy(s["hooks"]["SessionStart"][0])); json.dump(s,open(p,"w"),indent=2)' "$CHY1B/hooks.json"
CODEX_HOME="$CHY1B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y1e0.log" 2>&1; [[ $? -ne 0 ]]
[[ $(managed_count "$CHY1B/hooks.json" braind-session-start.sh) == 2 ]]; check "t7-1/9f8c-5 first revert REFUSED and left both exact duplicates" $?
CODEX_HOME="$CHY1B" bash "$INSTALL" --uninstall >"$TMP/y1e.log" 2>&1; [[ $? -ne 0 ]]; check "t7-1/9f8c-5 full uninstall also REFUSED over the ambiguous duplicates" $?
[[ $(managed_count "$CHY1B/hooks.json" braind-session-start.sh) == 2 ]]; check "t7-1/9f8c-5 second uninstall PRESERVED both duplicates" $?

# ---------- b55f t7-2: rollback removes the RECORDED occurrence, not a matcher twin ----------
# A user group with matcher `resume` carrying the recorded command is
# prepended ahead of the installer's unfiltered group (group_base={}).
# Rollback must identify the owned occurrence by its recorded group
# metadata — consuming the first command match deleted the user's.
CHY2="$TMP/chy2"
CODEX_HOME="$CHY2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHY2/hooks.json" <<'PY'
import copy,json,sys
p=sys.argv[1]; s=json.load(open(p))
cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHY2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y2a.log" 2>&1; check "t7-2 revert beside a prepended matcher duplicate exits 0" $?
python3 - "$CHY2/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==1 and g[0].get("matcher")=="resume" and len(g[0].get("hooks",[]))==1, g
assert "braind-session-start.sh" in g[0]["hooks"][0]["command"], g
PY
check "t7-2 revert removed the recorded unfiltered occurrence and kept the user's resume registration" $?
# reinstall identifies the same owned occurrence: refreshing it in
# place beside the matcher duplicate adds and claims nothing
CHY2C="$TMP/chy2c"
CODEX_HOME="$CHY2C" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHY2C/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHY2C" bash "$INSTALL" --hooks >"$TMP/y2c.log" 2>&1; check "t7-2 reinstall beside a distinguishable prepended matcher duplicate exits 0" $?
python3 - "$CHY2C/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==2 and g[0].get("matcher")=="resume" and len(g[0]["hooks"])==1 and len(g[1]["hooks"])==1, g
PY
check "t7-2 reinstall refreshed only the recorded unfiltered occurrence (still exactly the user's 2 registrations, resume first)" $?
# indistinguishable occurrences (record without group metadata,
# duplicates under differing matchers) must refuse BEFORE mutation
CHY2B="$TMP/chy2b"
CODEX_HOME="$CHY2B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHY2B" <<'PY'
import json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
s=json.load(open(hj)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(hj,"w"),indent=2); open(hj,"a").write("\n")
st=json.load(open(sp))
for e in st["installed"]: e.pop("group_created",None); e.pop("group_base",None)
json.dump(st,open(sp,"w"),indent=2)
PY
SUMY2B=$(sha256sum "$CHY2B/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHY2B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y2b.log" 2>&1; [[ $? -ne 0 ]]; check "t7-2 revert REFUSED when duplicate occurrences cannot be distinguished from the record" $?
[[ $(sha256sum "$CHY2B/hooks.json" | cut -d' ' -f1) == "$SUMY2B" && $(managed_count "$CHY2B/hooks.json" braind-session-start.sh) == 2 ]]; check "t7-2 ambiguity refusal mutated nothing (both occurrences intact)" $?

# ---------- b55f t7-3: interruption recorded by e138779 retries honestly ----------
# The exact pending-state shape the e138779 (t5) writer published for
# a pristine-v1 stage-2 rollback interrupted after intent but before
# unlink: NO legacy_v1/backup_owed keys anywhere (that writer had
# neither field), prior_state = its _snapshot of the synthetic v1
# state (installed=[], installed_sha256=None, settled). Retrying it
# must recover v1 ownership — not report an empty v2 stage as success.
CHY3="$TMP/chy3"; mklegacy "$CHY3" pristine
python3 - "$CHY3" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json")
cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
prior={"version":2,"created_hooks_json":True,"installed_sha256":None,"intended_exists":True,"installed":[],"settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":None}
intent={"version":2,"created_hooks_json":True,"installed_sha256":None,"intended_exists":False,"installed":[],"settled":False,"prior_state":prior,"prior_target_exists":True,"prior_target_sha256":cur}
json.dump(intent,open(os.path.join(home,".braind-codex-hooks-state.json"),"w"),indent=2)
PY
CODEX_HOME="$CHY3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y3a.log" 2>&1; check "t7-3 retry of an e138779-recorded interrupted v1 rollback exits 0" $?
[[ ! -e "$CHY3/hooks.json" ]]; check "t7-3 retry actually removed the pristine legacy hook (migrated e138779 shape, no false empty-stage success)" $?
! grep -q "owns no recorded entries" "$TMP/y3a.log"; check "t7-3 retry did not claim an empty stage while the hook stayed registered" $?

# ---------- b55f t7-4: equivalent quoting must not bypass the relocation guard ----------
# The user's B registration spelled with double quotes around the
# absolute path is the same validated literal the desired command
# names; comparing raw strings let reinstall duplicate it.
CHY4="$TMP/chy4"
CODEX_HOME="$CHY4" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHY4/hooks.json" "$COB" <<'PY'
import json,os,sys
p,repo=sys.argv[1:3]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"][0]["command"]='"'+os.path.join(repo,"clients/codex/hooks/scripts/braind-session-start.sh")+'"'
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMY4=$(sha256sum "$CHY4/hooks.json" | cut -d' ' -f1); SUMY4S=$(sha256sum "$CHY4/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHY4" bash "$COB/clients/codex/install.sh" --hooks >"$TMP/y4a.log" 2>&1; [[ $? -ne 0 ]]; check "t7-4 reinstall from B REFUSED when B's path is registered under double quoting" $?
[[ $(managed_count "$CHY4/hooks.json" braind-session-start.sh) == 1 ]]; check "t7-4 exactly one registration (the user's double-quoted spelling), not a duplicate pair" $?
[[ $(sha256sum "$CHY4/hooks.json" | cut -d' ' -f1) == "$SUMY4" && $(sha256sum "$CHY4/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMY4S" ]]; check "t7-4 refusal left hooks.json and the ownership record byte-identical" $?

# ---------- b55f t7-5: e138779 no-op upgrade still owes its first backup ----------
# The exact record e138779 settled for a byte-identical upgrade of an
# edited v1 file: created=false, the OBSERVED digest, and NO
# backup_owed key (that writer had no such field). A missing field is
# unknown, not false — the first modifying operation must mint the
# backup from the exact current (user) bytes.
CHY5="$TMP/chy5"; mklegacy "$CHY5" changed
SUMY5=$(sha256sum "$CHY5/hooks.json" | cut -d' ' -f1)
python3 - "$CHY5" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json")
cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
s=json.load(open(hj)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
st={"version":2,"created_hooks_json":False,"installed_sha256":cur,"intended_exists":True,
    "installed":[{"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":False,"group_base":{}}],
    "settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":cur}
json.dump(st,open(os.path.join(home,".braind-codex-hooks-state.json"),"w"),indent=2)
PY
[[ ! -e "$CHY5/hooks.json.bak-braind-hooks" ]]; check "t7-5 e138779-era fixture starts with no backup" $?
CODEX_HOME="$CHY5" bash "$INSTALL" --uninstall --stage 2 >"$TMP/y5a.log" 2>&1; check "t7-5 first modifying revert of the e138779-upgraded file exits 0" $?
[[ -f "$CHY5/hooks.json.bak-braind-hooks" && $(sha256sum "$CHY5/hooks.json.bak-braind-hooks" | cut -d' ' -f1) == "$SUMY5" ]]; check "t7-5 first modifying operation minted the backup == exact user bytes (missing backup_owed treated as unknown/owed)" $?
[[ -f "$CHY5/hooks.json" && $(managed_count "$CHY5/hooks.json" braind-session-start.sh) == 0 ]]; check "t7-5 revert kept the user file with the managed entry removed" $?

# ---------- b55f t8-1: interrupted rollback must reconcile prior ownership ----------
# A stage-2 uninstall recorded its intent (installed=[]) but was
# interrupted before hooks.json changed; only the description was
# then edited. Recovery must not adopt the intent's empty ownership
# and report success while the recorded hook stays registered: the
# prior owned entry is reconciled against the surviving file, the
# hook is removed, and the user's description edit is preserved.
CHZ1="$TMP/chz1"
CODEX_HOME="$CHZ1" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHZ1" <<'PY'
import copy,hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
prior=json.load(open(sp)); prior["prior_state"]=None
intent={"version":2,"created_hooks_json":True,"installed_sha256":None,"intended_exists":False,"installed":[],"settled":False,"prior_state":prior,"prior_target_exists":True,"prior_target_sha256":cur,"legacy_v1":False,"backup_owed":False,"protected":[]}
json.dump(intent,open(sp,"w"),indent=2)
s=json.load(open(hj)); s["description"]="user description after interrupt"; json.dump(s,open(hj,"w"),indent=2); open(hj,"a").write("\n")
PY
CODEX_HOME="$CHZ1" bash "$INSTALL" --uninstall --stage 2 >"$TMP/z1a.log" 2>&1; check "t8-1 retry of an interrupted stage-2 rollback (description edited since) exits 0" $?
[[ ! -e "$CHZ1/hooks.json" || $(managed_count "$CHZ1/hooks.json" braind-session-start.sh) == 0 ]]; check "t8-1 retry actually REMOVED the recorded hook (no false empty-stage success)" $?
! grep -q "owns no recorded entries" "$TMP/z1a.log"; check "t8-1 retry did not claim an empty stage while the hook stayed registered" $?
[[ ! -f "$CHZ1/hooks.json" || $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("description"))' "$CHZ1/hooks.json" 2>/dev/null) == "user description after interrupt" ]]; check "t8-1 surviving file kept the user's post-interrupt description edit" $?

# ---------- b55f t8-2a: a known foreign twin stays protected past reinstall ----------
# Reinstalling beside BOTH the managed unfiltered group and a
# user-added resume group carrying the same command must record the
# resume occurrence as NOT owned even though the command also has an
# owned occurrence. When the user then removes the unfiltered
# group, rollback must not select the remaining resume registration.
CHZ2="$TMP/chz2"
CODEX_HOME="$CHZ2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHZ2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHZ2" bash "$INSTALL" --hooks >"$TMP/z2a.log" 2>&1; check "t8-2a reinstall beside the user's resume twin exits 0" $?
python3 - "$CHZ2/.braind-codex-hooks-state.json" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
assert any(e.get("group_base")=={"matcher":"resume"} for e in s.get("protected",[])), s
PY
check "t8-2a reinstall recorded the resume occurrence as protected (not owned) beside the owned one" $?
python3 - "$CHZ2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHZ2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/z2b.log" 2>&1; check "t8-2a rollback after the user removed the owned unfiltered group exits 0" $?
python3 - "$CHZ2/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==1 and g[0].get("matcher")=="resume" and len(g[0].get("hooks",[]))==1, g
assert "braind-session-start.sh" in g[0]["hooks"][0]["command"], g
PY
check "t8-2a rollback PRESERVED the user's resume registration (never selected as the owned occurrence)" $?

# ---------- b55f t8-2b: same-base candidates with differing groups refuse ----------
# Two groups share the recorded group base, but the user's group
# also carries a foreign hook after its copy of the recorded
# command. Choosing the first match would shift that foreign hook's
# in-group trust index and leave the installer group registered:
# rollback must refuse before mutation instead.
CHZ2B="$TMP/chz2b"
CODEX_HOME="$CHZ2B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHZ2B/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"hooks":[{"type":"command","command":cmd},{"type":"command","command":"/tools/foreign-twin.sh"}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMZ2B=$(sha256sum "$CHZ2B/hooks.json" | cut -d' ' -f1); SUMZ2BS=$(sha256sum "$CHZ2B/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHZ2B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/z2c.log" 2>&1; [[ $? -ne 0 ]]; check "t8-2b rollback REFUSED when same-base candidates sit in differing groups (one carries a foreign hook)" $?
[[ $(sha256sum "$CHZ2B/hooks.json" | cut -d' ' -f1) == "$SUMZ2B" && $(sha256sum "$CHZ2B/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMZ2BS" && $(managed_count "$CHZ2B/hooks.json" braind-session-start.sh) == 2 && $(has_cmd "$CHZ2B/hooks.json" "foreign-twin.sh") == yes ]]; check "t8-2b refusal mutated nothing (hooks, record, foreign hook and both copies intact)" $?

# ---------- b55f t8-3: a partial v2 record grants no legacy authority ----------
# {"version":2,"installed":[]} beside a user registration is not a
# complete record any shipped writer produced (e138779 always wrote
# the creation flag and target-state fields): it must be refused
# whole, never migrated into legacy deletion-by-path authority.
CHZ3="$TMP/chz3"; mkdir -p "$CHZ3"
python3 - "$CHZ3" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
home,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"description":"user config","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
with open(os.path.join(home,"hooks.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump({"version":2,"installed":[]},f); f.write("\n")
PY
SUMZ3=$(sha256sum "$CHZ3/hooks.json" | cut -d' ' -f1); SUMZ3S=$(sha256sum "$CHZ3/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHZ3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/z3a.log" 2>&1; [[ $? -ne 0 ]]; check "t8-3 partial v2 record REFUSED on rollback (no legacy migration from an incomplete shape)" $?
[[ $(sha256sum "$CHZ3/hooks.json" | cut -d' ' -f1) == "$SUMZ3" && $(sha256sum "$CHZ3/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMZ3S" && $(managed_count "$CHZ3/hooks.json" braind-session-start.sh) == 1 ]]; check "t8-3 refusal left the user registration and the partial record byte-identical" $?

# ---------- b55f t8-4: single-quoted literal path hits the relocation guard ----------
# B's absolute path in single quotes is the same literal the desired
# command names (shlex.quote returns the bare spelling for this
# path, so the quoted_eq check alone missed it) — reinstall from B
# must refuse exactly as the double-quoted spelling does (t7-4).
CHZ4="$TMP/chz4"
CODEX_HOME="$CHZ4" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHZ4/hooks.json" "$COB" <<'PY'
import json,os,sys
p,repo=sys.argv[1:3]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"][0]["command"]="'"+os.path.join(repo,"clients/codex/hooks/scripts/braind-session-start.sh")+"'"
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMZ4=$(sha256sum "$CHZ4/hooks.json" | cut -d' ' -f1); SUMZ4S=$(sha256sum "$CHZ4/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHZ4" bash "$COB/clients/codex/install.sh" --hooks >"$TMP/z4a.log" 2>&1; [[ $? -ne 0 ]]; check "t8-4 reinstall from B REFUSED when B's path is registered under single quoting" $?
[[ $(managed_count "$CHZ4/hooks.json" braind-session-start.sh) == 1 ]]; check "t8-4 exactly one registration (the user's single-quoted spelling), not a duplicate pair" $?
[[ $(sha256sum "$CHZ4/hooks.json" | cut -d' ' -f1) == "$SUMZ4" && $(sha256sum "$CHZ4/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMZ4S" ]]; check "t8-4 refusal left hooks.json and the ownership record byte-identical" $?

# ---------- 1de6-1: full uninstall after skills-only install keeps user hook ----------
CHQ1="$TMP/chq1"
CODEX_HOME="$CHQ1" bash "$INSTALL" >/dev/null 2>&1
python3 - "$CHQ1/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"hooks":{"SessionStart":[{"matcher":"resume","hooks":[{"type":"command","command":cmd}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMQ1=$(sha256sum "$CHQ1/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ1" bash "$INSTALL" --uninstall >"$TMP/q1.log" 2>&1; check "1de6-1 full uninstall after stage1-only install exits 0" $?
[[ $(sha256sum "$CHQ1/hooks.json" | cut -d' ' -f1) == "$SUMQ1" && $(managed_count "$CHQ1/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6-1 user-authored resume hook PRESERVED (no hook record, no path-fallback deletion)" $?
[[ ! -e "$CHQ1/skills/learn/SKILL.md" ]]; check "1de6-1 stage1 skills still removed by full uninstall" $?

# ---------- 1de6-2: duplicate within one group refuses (wrong-copy removal) ----------
CHQ2="$TMP/chq2"
CODEX_HOME="$CHQ2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHQ2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); g=s["hooks"]["SessionStart"][0]
copy=dict(g["hooks"][0])
g["hooks"]=[copy,{"type":"command","command":"/tools/audit.sh"},g["hooks"][0]]
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMQ2=$(sha256sum "$CHQ2/hooks.json" | cut -d' ' -f1); SUMQ2S=$(sha256sum "$CHQ2/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q2.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-2 rollback REFUSED when duplicates share one group with a foreign hook between them" $?
[[ $(sha256sum "$CHQ2/hooks.json" | cut -d' ' -f1) == "$SUMQ2" && $(sha256sum "$CHQ2/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMQ2S" ]]; check "1de6-2 refusal left hooks.json, record and audit position byte-identical" $?

# ---------- 1de6-3: undoing a user duplicate is ambiguous, never false success ----------
CHQ3="$TMP/chq3"
CODEX_HOME="$CHQ3" bash "$INSTALL" --hooks >/dev/null 2>&1
cp "$CHQ3/hooks.json" "$TMP/q3-saved.json"
python3 - "$CHQ3/hooks.json" <<'PY'
import copy,json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"].append(copy.deepcopy(s["hooks"]["SessionStart"][0]))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHQ3" bash "$INSTALL" --hooks >"$TMP/q3a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-3/9f8c-5 reinstall beside identical duplicate group REFUSED (no identifiable owned occurrence)" $?
SUMQ3=$(sha256sum "$CHQ3/hooks.json" | cut -d' ' -f1); SUMQ3S=$(sha256sum "$CHQ3/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q3b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-3/9f8c-5 rollback REFUSED over the identical duplicates" $?
[[ $(sha256sum "$CHQ3/hooks.json" | cut -d' ' -f1) == "$SUMQ3" && $(sha256sum "$CHQ3/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMQ3S" && $(managed_count "$CHQ3/hooks.json" braind-session-start.sh) == 2 ]]; check "1de6-3/9f8c-5 refusal kept both hooks and retained ownership (no false already-gone success)" $?

# ---------- 1de6-4/1de6t2-3: interrupted first install, ambiguous publication ----------
# Superseded by 1de6 turn 2 finding 3: this surviving state is
# byte-identical to "published, then the user added the matcher", so
# recovery must REFUSE with the intent retained, never settle it as
# "never published" (the explicit two-history case is 1de6t2-3 below).
CHQ4="$TMP/chq4"; mkdir -p "$CHQ4"
python3 - "$CHQ4" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json")
orig=(json.dumps({"hooks":{"SessionStart":[]}},indent=2)+"\n").encode()
open(hj,"wb").write(orig)
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{}}
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(b"unpublished intended bytes").hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(orig).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
# the user then authors their own matcher-specific registration
s=json.loads(orig); s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
with open(hj,"w") as f: json.dump(s,f,indent=2); f.write("\n")
PY
SUMQ4=$(sha256sum "$CHQ4/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ4" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q4.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-4 recovery REFUSED: surviving matcher registration cannot prove publication never landed" $?
[[ $(sha256sum "$CHQ4/hooks.json" | cut -d' ' -f1) == "$SUMQ4" && $(managed_count "$CHQ4/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6-4 refusal PRESERVED the surviving resume hook" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is False and len(s.get("installed") or [])==1, s' "$CHQ4/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6-4 pending intent retained as evidence (not settled over ambiguous bytes)" $?
CODEX_HOME="$CHQ4" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q4b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-4 second uninstall still refuses (no false owns-nothing success)" $?
[[ $(managed_count "$CHQ4/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6-4 second refusal still preserves the hook" $?

# ---------- 1de6-5: one field removed from a modern record grants no legacy authority ----------
CHQ5="$TMP/chq5"; mkdir -p "$CHQ5"
python3 - "$CHQ5" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
home,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
with open(os.path.join(home,"hooks.json"),"w") as f: json.dump({"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}},f,indent=2); f.write("\n")
doc={"version":2,"created_hooks_json":False,"installed_sha256":None,"intended_exists":True,"installed":[],"settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":None,"backup_owed":True,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMQ5=$(sha256sum "$CHQ5/hooks.json" | cut -d' ' -f1); SUMQ5S=$(sha256sum "$CHQ5/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ5" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q5.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-5 modern record missing only legacy_v1 REFUSED (inconsistent field combination, no legacy migration)" $?
[[ $(sha256sum "$CHQ5/hooks.json" | cut -d' ' -f1) == "$SUMQ5" && $(sha256sum "$CHQ5/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMQ5S" ]]; check "1de6-5 refusal left user hook and record byte-identical" $?

# ---------- 1de6-6: directory at backup path refuses before first modification ----------
CHQ6="$TMP/chq6"; mkdir -p "$CHQ6/hooks.json.bak-braind-hooks"
printf '%s\n' '{"description":"user","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}}' > "$CHQ6/hooks.json"
SUMQ6=$(sha256sum "$CHQ6/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHQ6" bash "$INSTALL" --hooks >"$TMP/q6.log" 2>&1; [[ $? -ne 0 ]]; check "1de6-6 install REFUSED when the backup path is an unusable directory" $?
[[ $(sha256sum "$CHQ6/hooks.json" | cut -d' ' -f1) == "$SUMQ6" && -d "$CHQ6/hooks.json.bak-braind-hooks" && $(managed_count "$CHQ6/hooks.json" braind-session-start.sh) == 0 ]]; check "1de6-6 refusal modified no hooks.json and left the directory in place" $?

# ---------- 1de6-7: round trip restores a pre-existing document exactly ----------
CHQ7="$TMP/chq7"; mkdir -p "$CHQ7"
printf '%s\n' '{"description":"","hooks":{"Stop":[{"hooks":[{"type":"command","command":"/tools/stop.sh"}]}]}}' > "$CHQ7/hooks.json"
CODEX_HOME="$CHQ7" bash "$INSTALL" --hooks >"$TMP/q7a.log" 2>&1; check "1de6-7 install over empty-description user doc exits 0" $?
[[ $(python3 -c 'import json,sys; print(repr(json.load(open(sys.argv[1])).get("description")))' "$CHQ7/hooks.json") == "''" ]]; check "1de6-7 install preserved the explicitly empty description" $?
CODEX_HOME="$CHQ7" bash "$INSTALL" --uninstall --stage 2 >"$TMP/q7b.log" 2>&1; check "1de6-7 rollback exits 0" $?
python3 - "$CHQ7/hooks.json" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1]))
assert doc=={"description":"","hooks":{"Stop":[{"hooks":[{"type":"command","command":"/tools/stop.sh"}]}]}}, doc
PY
check "1de6-7 rollback restored the pre-existing document (no installer description, no introduced SessionStart key)" $?

# ---------- 1de6-8: stage1 rollback keeps pre-existing empty directories ----------
CHQ8="$TMP/chq8"; mkdir -p "$CHQ8/skills/learn" "$CHQ8/agents"
CODEX_HOME="$CHQ8" bash "$INSTALL" >"$TMP/q8a.log" 2>&1; check "1de6-8 stage1 install over pre-existing empty dirs exits 0" $?
CODEX_HOME="$CHQ8" bash "$INSTALL" --uninstall --stage 1 >"$TMP/q8b.log" 2>&1; check "1de6-8 stage1 rollback exits 0" $?
[[ -d "$CHQ8/skills/learn" && -d "$CHQ8/skills" && -d "$CHQ8/agents" ]]; check "1de6-8 pre-existing empty skills/learn, skills and agents directories SURVIVED rollback" $?
[[ ! -e "$CHQ8/skills/learn/SKILL.md" ]]; check "1de6-8 managed skill files still removed" $?

# ---------- 1de6t2-1: first stage-2 install must not claim matcher-specific user hooks ----------
CHR1="$TMP/chr1"; mkdir -p "$CHR1"
python3 - "$CHR1/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"hooks":{"SessionStart":[
 {"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":11}]},
 {"matcher":"compact","hooks":[{"type":"command","command":cmd,"timeout":22}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMR1=$(sha256sum "$CHR1/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHR1" bash "$INSTALL" --hooks >"$TMP/r1a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t2-1 first --hooks REFUSED over matcher-specific user registrations" $?
[[ $(sha256sum "$CHR1/hooks.json" | cut -d' ' -f1) == "$SUMR1" && $(managed_count "$CHR1/hooks.json" braind-session-start.sh) == 2 ]]; check "1de6t2-1 refusal left BOTH user registrations byte-identical (none claimed or emptied)" $?
[[ ! -e "$CHR1/.braind-codex-hooks-state.json" && ! -e "$CHR1/hooks.json.bak-braind-hooks" ]]; check "1de6t2-1 refusal recorded no hook ownership and minted no backup" $?

# ---------- 1de6t2-2: editing a protected hook keeps its protection ----------
CHR2="$TMP/chr2"
CODEX_HOME="$CHR2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHR2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHR2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} for e in s.get("protected",[])), s' "$CHR2/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t2-2 setup: resume occurrence recorded protected" $?
python3 - "$CHR2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
s["hooks"]["SessionStart"][0]["hooks"][0]["timeout"]=17
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHR2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r2.log" 2>&1
python3 - "$CHR2/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==1 and g[0].get("matcher")=="resume" and len(g[0].get("hooks",[]))==1 and g[0]["hooks"][0].get("timeout")==17, g
PY
check "1de6t2-2 rollback PRESERVED the timeout-edited protected resume hook (matcher still distinguishes it)" $?

# ---------- 1de6t2-3: ambiguous interrupted first-install publication refuses, both histories ----------
# History A: interrupted before publication, user adds a resume hook.
# History B: interrupted after publication, user adds matcher resume
# to the installed group. Both converge on byte-identical hooks.json
# and intent records, so both must get the same refusal.
for HIST in a b; do
  CHR3="$TMP/chr3$HIST"; mkdir -p "$CHR3"
  python3 - "$CHR3" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json")
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
orig=(json.dumps({"hooks":{"SessionStart":[]}},indent=2)+"\n").encode()
intended=(json.dumps({"description":"d","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}},indent=2)+"\n").encode()
final=(json.dumps({"description":"d","hooks":{"SessionStart":[{"matcher":"resume","hooks":[{"type":"command","command":cmd}]}]}},indent=2)+"\n").encode()
open(hj,"wb").write(final)
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd},"event_created":False,"hooks_key_created":False,"description_added_sha256":hashlib.sha256(b"d").hexdigest()}
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(intended).hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(orig).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
  SUMR3=$(sha256sum "$CHR3/hooks.json" | cut -d' ' -f1); SUMR3S=$(sha256sum "$CHR3/.braind-codex-hooks-state.json" | cut -d' ' -f1)
  CODEX_HOME="$CHR3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r3$HIST.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t2-3 history $HIST rollback REFUSED (publication ambiguous, no owns-nothing success)" $?
  [[ $(sha256sum "$CHR3/hooks.json" | cut -d' ' -f1) == "$SUMR3" && $(sha256sum "$CHR3/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMR3S" && $(managed_count "$CHR3/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t2-3 history $HIST hook preserved and pending intent retained byte-identical" $?
done
cmp -s "$TMP/chr3a/hooks.json" "$TMP/chr3b/hooks.json"; check "1de6t2-3 the two histories really are byte-identical on disk" $?

# ---------- 1de6t2-4: interrupted rollback keeps the duplicate-count check ----------
CHR4="$TMP/chr4"
CODEX_HOME="$CHR4" bash "$INSTALL" --hooks >/dev/null 2>&1
cp "$CHR4/hooks.json" "$TMP/r4-saved.json"
python3 - "$CHR4/hooks.json" <<'PY'
import copy,json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"].append(copy.deepcopy(s["hooks"]["SessionStart"][0]))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHR4" bash "$INSTALL" --hooks >"$TMP/r4a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t2-4/9f8c-5 setup reinstall beside identical duplicate REFUSED (fixture below records the duplicate protected explicitly)" $?
python3 - "$CHR4" <<'PY'
import copy,hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
prior=json.load(open(sp)); cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
_prot=copy.deepcopy(prior["installed"][0]); _prot["group_created"]=False
for _k in ("event_created","hooks_key_created","description_added_sha256"): _prot.pop(_k,None)
prior["protected"]=[_prot]
intent={"version":2,"created_hooks_json":prior["created_hooks_json"],"installed_sha256":hashlib.sha256(b"unpublished post-rollback bytes").hexdigest(),"intended_exists":True,"installed":[],"settled":False,"prior_state":prior,"prior_target_exists":True,"prior_target_sha256":cur,"legacy_v1":False,"backup_owed":False,"protected":prior.get("protected",[])}
with open(sp,"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
cp "$TMP/r4-saved.json" "$CHR4/hooks.json"
SUMR4=$(sha256sum "$CHR4/hooks.json" | cut -d' ' -f1); SUMR4S=$(sha256sum "$CHR4/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHR4" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r4b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t2-4 retry REFUSED when the duplicate was undone under a pending rollback intent" $?
[[ $(sha256sum "$CHR4/hooks.json" | cut -d' ' -f1) == "$SUMR4" && $(sha256sum "$CHR4/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMR4S" && $(managed_count "$CHR4/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t2-4 refusal kept the surviving hook and retained the pending intent" $?

# ---------- 1de6t2-5: modern record missing only `protected` grants no deletion ----------
CHR5="$TMP/chr5"
CODEX_HOME="$CHR5" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHR5/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHR5" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHR5" <<'PY'
import json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); s=json.load(open(hj))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
json.dump(s,open(hj,"w"),indent=2); open(hj,"a").write("\n")
sp=os.path.join(home,".braind-codex-hooks-state.json"); st=json.load(open(sp))
assert st.get("protected"), st
del st["protected"]
json.dump(st,open(sp,"w"),indent=2); open(sp,"a").write("\n")
PY
SUMR5=$(sha256sum "$CHR5/hooks.json" | cut -d' ' -f1); SUMR5S=$(sha256sum "$CHR5/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHR5" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r5.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t2-5 rollback REFUSED on a modern record (hook/metadata entries) missing only protected" $?
[[ $(sha256sum "$CHR5/hooks.json" | cut -d' ' -f1) == "$SUMR5" && $(sha256sum "$CHR5/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMR5S" && $(managed_count "$CHR5/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t2-5 refusal left the resume hook and the partial record byte-identical" $?

# ---------- 1de6t2-6: reinstall computes metadata ownership from the current doc ----------
CHR6="$TMP/chr6"; mkdir -p "$CHR6"; printf '{}\n' > "$CHR6/hooks.json"
CODEX_HOME="$CHR6" bash "$INSTALL" --hooks >/dev/null 2>&1
printf '%s\n' '{"hooks":{"SessionStart":[]}}' > "$CHR6/hooks.json"
CODEX_HOME="$CHR6" bash "$INSTALL" --hooks >"$TMP/r6a.log" 2>&1; check "1de6t2-6 reinstall over the user replacement exits 0" $?
CODEX_HOME="$CHR6" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r6b.log" 2>&1; check "1de6t2-6 rollback after replacement exits 0" $?
python3 - "$CHR6/hooks.json" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1]))
assert doc=={"hooks":{"SessionStart":[]}}, doc
PY
check "1de6t2-6 rollback restored the USER REPLACEMENT exactly (historical hooks/event flags not inherited)" $?
CHR6B="$TMP/chr6b"; mkdir -p "$CHR6B"; printf '%s\n' '{"description":"mine","hooks":{"SessionStart":[]}}' > "$CHR6B/hooks.json"
CODEX_HOME="$CHR6B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); del s["description"]; json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHR6B/hooks.json"
CODEX_HOME="$CHR6B" bash "$INSTALL" --hooks >"$TMP/r6c.log" 2>&1; check "1de6t2-6 reinstall after the user removed their description exits 0" $?
CODEX_HOME="$CHR6B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/r6d.log" 2>&1; check "1de6t2-6 converse rollback exits 0" $?
python3 - "$CHR6B/hooks.json" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1]))
assert doc=={"hooks":{"SessionStart":[]}}, doc
PY
check "1de6t2-6 converse: installer-added description removed on rollback (not left behind)" $?

# ---------- 1de6t2-8: interrupted stage-1 install cannot claim a never-created dir ----------
CHR8="$TMP/chr8"; mkdir -p "$CHR8/agents"
python3 - "$CHR8" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
home,root=sys.argv[1:3]
src=open(os.path.join(root,"agents","braind-agent.toml"),"rb").read()
doc={"files":{},"created_dirs":["agents"],"pending":{"agents/braind-agent.toml":{"sha256":hashlib.sha256(src).hexdigest(),"prior_exists":False,"prior_sha256":None}}}
with open(os.path.join(home,".braind-codex-manifest.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHR8" bash "$INSTALL" --uninstall --stage 1 >"$TMP/r8.log" 2>&1; check "1de6t2-8 stage1 rollback over an interrupted-install manifest exits 0" $?
[[ -d "$CHR8/agents" ]]; check "1de6t2-8 user-created empty agents/ SURVIVED (pending creation is not confirmed creation)" $?
CHR8B="$TMP/chr8b"
CODEX_HOME="$CHR8B" bash "$INSTALL" >/dev/null 2>&1
CODEX_HOME="$CHR8B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/r8b.log" 2>&1; check "1de6t2-8 confirmed-create rollback exits 0" $?
[[ ! -d "$CHR8B/agents" ]]; check "1de6t2-8 a directory the installer DID create (confirmed after its payload landed) is still pruned" $?

# ---------- 1de6t3-1: protected exact definition wins over matcher fallback ----------
# The user's PREPENDED resume hook (timeout 17) is recorded protected
# on reinstall. The user then adds matcher resume to the INSTALLER's
# group, so both groups share that base while their hook definitions
# still differ (timeout 17 vs the shipped default). Rollback must
# reserve the protected occurrence by its EXACT definition first and
# remove the installer's default hook, never the protected one.
CHS1="$TMP/chs1"
CODEX_HOME="$CHS1" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHS1/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHS1" bash "$INSTALL" --hooks >"$TMP/s1t3.log" 2>&1; check "1de6t3-1 reinstall beside the prepended timeout-17 resume hook exits 0" $?
python3 - "$CHS1/.braind-codex-hooks-state.json" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
assert any(e.get("group_base")=={"matcher":"resume"} and (e.get("hook") or {}).get("timeout")==17 for e in s.get("protected",[])), s
PY
check "1de6t3-1 setup: timeout-17 resume occurrence recorded protected with its exact definition" $?
python3 - "$CHS1/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
for g in s["hooks"]["SessionStart"]:
    if "matcher" not in g and g.get("hooks") and "timeout" not in g["hooks"][0]:
        g["matcher"]="resume"
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHS1" bash "$INSTALL" --uninstall --stage 2 >"$TMP/s1t3b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t3-1/9f8c-2 rollback REFUSED after the owned group acquires matcher resume (group metadata edited, hook definition alone proves nothing)" $?
python3 - "$CHS1/hooks.json" <<'PY'
import json,sys
hooks=[h for g in json.load(open(sys.argv[1]))["hooks"]["SessionStart"] for h in g.get("hooks",[]) if "braind-session-start.sh" in h.get("command","")]
assert len(hooks)==2 and any(h.get("timeout")==17 for h in hooks), hooks
PY
check "1de6t3-1/9f8c-2 refusal PRESERVED both the protected timeout-17 hook and the edited default hook" $?

# ---------- 1de6t3-2 (narrowed by 1de6t8-3): interrupted rollback, distinct survivor ----------
# An unfiltered timeout-17 copy is recorded protected beside the
# owned default hook (same group base {}, distinct definition).
# Rollback is interrupted after its intent write and only the
# timeout-17 copy is removed. As of t8-3 recovery must NOT settle
# this either way: "timeout-17 copy deleted, owned survived" and
# "owned deleted, timeout-17 copy edited (timeout removed) into
# the owned form" are byte-identical, so the retry REFUSES with
# the hook and intent retained — never the t3-era empty-ownership
# false success, and never a guess at which copy survived.
CHS2="$TMP/chs2"
CODEX_HOME="$CHS2" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHS2/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"hooks":[{"type":"command","command":cmd,"timeout":17}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHS2" bash "$INSTALL" --hooks >"$TMP/s2t3.log" 2>&1; check "1de6t3-2 setup reinstall beside the unfiltered timeout-17 copy exits 0" $?
python3 - "$CHS2" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
prior=json.load(open(sp))
assert any((e.get("hook") or {}).get("timeout")==17 for e in prior.get("protected",[])), prior
cur=hashlib.sha256(open(hj,"rb").read()).hexdigest()
intent={"version":2,"created_hooks_json":prior["created_hooks_json"],"installed_sha256":hashlib.sha256(b"unpublished post-rollback bytes t3").hexdigest(),"intended_exists":True,"installed":[],"settled":False,"prior_state":prior,"prior_target_exists":True,"prior_target_sha256":cur,"legacy_v1":False,"backup_owed":False,"protected":prior.get("protected",[])}
with open(sp,"w") as f: json.dump(intent,f,indent=2); f.write("\n")
s=json.load(open(hj))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if not any(h.get("timeout")==17 for h in g.get("hooks",[]))]
json.dump(s,open(hj,"w"),indent=2); open(hj,"a").write("\n")
PY
check "1de6t3-2 setup: timeout-17 copy was protected and is now the only copy removed" $?
CODEX_HOME="$CHS2" bash "$INSTALL" --uninstall --stage 2 >"$TMP/s2t3b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t3-2/t8-3 retry of the interrupted rollback REFUSED (survivor fits both histories; no empty-ownership false success)" $?
[[ $(managed_count "$CHS2/hooks.json" braind-session-start.sh) == 1 ]] && python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is False, s' "$CHS2/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t3-2/t8-3 surviving hook preserved and pending intent retained (ownership NOT settled empty)" $?
! grep -q "owns no recorded entries" "$TMP/s2t3b.log"; check "1de6t3-2 retry did not report an empty stage while its hook survived" $?

# ---------- 1de6t3-3: exact intended hook still cannot prove an unpublished install ----------
# Both histories converge on byte-identical hooks.json + intent:
# (a) interrupted BEFORE publication, the user added the plain exact
# hook and edited the description; (b) published, then the user
# edited only the description. Neither whole-file digest matches,
# so even an EXACT surviving definition cannot prove publication.
for HIST in a b; do
  CHS3="$TMP/chs3$HIST"; mkdir -p "$CHS3"
  python3 - "$CHS3" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json")
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
orig=(json.dumps({"hooks":{"SessionStart":[]}},indent=2)+"\n").encode()
intended=(json.dumps({"description":"d","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}},indent=2)+"\n").encode()
final=(json.dumps({"description":"user edited description","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}},indent=2)+"\n").encode()
open(hj,"wb").write(final)
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd},"event_created":False,"hooks_key_created":False,"description_added_sha256":hashlib.sha256(b"d").hexdigest()}
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(intended).hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(orig).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
  SUMS3=$(sha256sum "$CHS3/hooks.json" | cut -d' ' -f1); SUMS3S=$(sha256sum "$CHS3/.braind-codex-hooks-state.json" | cut -d' ' -f1)
  CODEX_HOME="$CHS3" bash "$INSTALL" --uninstall --stage 2 >"$TMP/s3t3$HIST.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t3-3 history $HIST rollback REFUSED (exact hook does not prove publication when neither digest matches)" $?
  [[ $(sha256sum "$CHS3/hooks.json" | cut -d' ' -f1) == "$SUMS3" && $(sha256sum "$CHS3/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMS3S" && $(managed_count "$CHS3/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t3-3 history $HIST plain hook preserved and pending intent retained byte-identical" $?
done
cmp -s "$TMP/chs3a/hooks.json" "$TMP/chs3b/hooks.json"; check "1de6t3-3 the two histories really are byte-identical on disk" $?

# ---------- 1de6t3-4: first install refuses multiple plain registrations ----------
# One unfiltered group carries checkout A's exact command, a user
# audit hook, and checkout B's command, with NO ownership record.
# A historical installer placed ONE hook: installing from A must
# refuse before claiming or deleting either registration.
CHS4="$TMP/chs4"; mkdir -p "$CHS4"
python3 - "$CHS4/hooks.json" "$CODEX_DIR" "$COB" <<'PY'
import json,os,shlex,sys
p,root,repo_b=sys.argv[1:4]
cmd_a=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
cmd_b=shlex.quote(os.path.join(repo_b,"clients/codex/hooks/scripts/braind-session-start.sh"))
doc={"hooks":{"SessionStart":[{"hooks":[
 {"type":"command","command":cmd_a},
 {"type":"command","command":"/tools/audit.sh"},
 {"type":"command","command":cmd_b}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMS4=$(sha256sum "$CHS4/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHS4" bash "$INSTALL" --hooks >"$TMP/s4t3.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t3-4 first --hooks REFUSED over two plain registrations from different checkouts in one group" $?
[[ $(sha256sum "$CHS4/hooks.json" | cut -d' ' -f1) == "$SUMS4" && $(managed_count "$CHS4/hooks.json" braind-session-start.sh) == 2 && $(has_cmd "$CHS4/hooks.json" "audit.sh") == yes ]]; check "1de6t3-4 refusal preserved BOTH checkout registrations and the audit hook byte-identical" $?
[[ ! -e "$CHS4/.braind-codex-hooks-state.json" && ! -e "$CHS4/hooks.json.bak-braind-hooks" ]]; check "1de6t3-4 refusal recorded no hook ownership and minted no backup" $?

# ---------- 1de6t3-5/6a: stage-1 ownership derives from installer acts ----------
# A sitecustomize shim patches os.replace in the installer's own
# python processes to inject a user act at the exact controlled
# point: agent-edit appends after the agent payload lands but
# before manifest settlement; agents-dir creates the agents dir
# (mode 0700) after the intent manifest lands but before the
# payload write. Both windows must never mint ownership.
RACEPY="$TMP/racepy"; mkdir -p "$RACEPY"
cat > "$RACEPY/sitecustomize.py" <<'PY'
import os
_mode = os.environ.get("BRAIND_TEST_RACE")
if _mode:
    _real_replace = os.replace
    _real_link = os.link
    def _inject(_d):
        try:
            if _mode == "agent-edit" and _d.endswith("agents/braind-agent.toml"):
                with open(_d, "ab") as _f:
                    _f.write(b"\n# user edit after publish\n")
            elif _mode == "agents-dir" and os.path.basename(_d) == ".braind-codex-manifest.json":
                _agents = os.path.join(os.path.dirname(_d), "agents")
                if not os.path.lexists(_agents):
                    os.mkdir(_agents, 0o700)
        except OSError:
            pass
    def _patched_replace(src, dst, *a, **k):
        _r = _real_replace(src, dst, *a, **k)
        _inject(str(dst))
        return _r
    def _patched_link(src, dst, *a, **k):
        # Expected-absent payloads publish by link since 1de6t4-5;
        # that landing is the same post-publish injection point.
        _r = _real_link(src, dst, *a, **k)
        _inject(str(dst))
        return _r
    os.replace = _patched_replace
    os.link = _patched_link
PY
CHS5="$TMP/chs5"
env CODEX_HOME="$CHS5" PYTHONPATH="$RACEPY" BRAIND_TEST_RACE=agent-edit bash "$INSTALL" >"$TMP/s5t3.log" 2>&1; check "1de6t3-5 install with an edit injected between agent publish and manifest settlement exits 0" $?
grep -q "user edit after publish" "$CHS5/agents/braind-agent.toml"; check "1de6t3-5 injected user edit is present in the installed agent file" $?
python3 - "$CHS5" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
home,root=sys.argv[1:3]
want=hashlib.sha256(open(os.path.join(root,"agents","braind-agent.toml"),"rb").read()).hexdigest()
doc=json.load(open(os.path.join(home,".braind-codex-manifest.json")))
assert doc["files"].get("agents/braind-agent.toml")==want, (doc, want)
PY
check "1de6t3-5 manifest settled with the INTENDED shipped digest, not the injected edit's digest" $?
grep -qi "intervening edit" "$TMP/s5t3.log"; check "1de6t3-5 install reports the intervening edit" $?
CODEX_HOME="$CHS5" bash "$INSTALL" --uninstall --stage 1 >"$TMP/s5t3b.log" 2>&1; check "1de6t3-5 stage-1 rollback exits 0" $?
grep -q "user edit after publish" "$CHS5/agents/braind-agent.toml" 2>/dev/null; check "1de6t3-5 rollback PRESERVED the intervening user edit (agent not deleted as installer bytes)" $?
CHS6A="$TMP/chs6a"
env CODEX_HOME="$CHS6A" PYTHONPATH="$RACEPY" BRAIND_TEST_RACE=agents-dir bash "$INSTALL" >"$TMP/s6t3.log" 2>&1; check "1de6t3-6a install with a user agents dir created between intent and payload exits 0" $?
[[ -f "$CHS6A/agents/braind-agent.toml" && $(stat -c %a "$CHS6A/agents") == 700 ]]; check "1de6t3-6a agent landed inside the user's mode-0700 agents dir" $?
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert "agents" not in (d.get("created_dirs") or []), d' "$CHS6A/.braind-codex-manifest.json"; check "1de6t3-6a manifest does NOT claim a directory the installer never created" $?
CODEX_HOME="$CHS6A" bash "$INSTALL" --uninstall --stage 1 >"$TMP/s6t3b.log" 2>&1; check "1de6t3-6a stage-1 rollback exits 0" $?
[[ -d "$CHS6A/agents" && $(stat -c %a "$CHS6A/agents") == 700 ]]; check "1de6t3-6a rollback KEPT the user-created agents dir (file removed, dir preserved)" $?

# ---------- 1de6t3-6b: recovery keeps a confirmed parent under a later pending ----------
# skills/ was confirmed by the settled attach copy; a LATER skill
# copy (learn) was interrupted before its payload landed. Recovery
# of that pending must not discard the already-confirmed skills
# parent, or rollback leaves skills/ behind empty forever.
CHS6B="$TMP/chs6b"; mkdir -p "$CHS6B/skills/attach"
cp "$CODEX_DIR/skills/attach/SKILL.md" "$CHS6B/skills/attach/SKILL.md"
python3 - "$CHS6B" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
home,root=sys.argv[1:3]
def sha(p): return hashlib.sha256(open(p,"rb").read()).hexdigest()
doc={"files":{"skills/attach/SKILL.md":sha(os.path.join(root,"skills/attach/SKILL.md"))},
     "created_dirs":[{"path":d,"id":[os.lstat(os.path.join(home,d)).st_dev,os.lstat(os.path.join(home,d)).st_ino]} for d in ("skills","skills/attach")],
     "pending":{"skills/learn/SKILL.md":{"sha256":sha(os.path.join(root,"skills/learn/SKILL.md")),"prior_exists":False,"prior_sha256":None}}}
with open(os.path.join(home,".braind-codex-manifest.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHS6B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/s6t3c.log" 2>&1; check "1de6t3-6b stage-1 rollback over a later interrupted skill copy exits 0" $?
[[ ! -e "$CHS6B/skills/attach/SKILL.md" && ! -d "$CHS6B/skills/attach" ]]; check "1de6t3-6b settled attach copy and its directory removed" $?
[[ ! -d "$CHS6B/skills" ]]; check "1de6t3-6b confirmed skills parent PRUNED (pending child did not discard confirmed ownership, no empty leftover)" $?

# ---------- 1de6t4-1: no-op first install claims nothing it never published ----------
# No ownership record; the file already holds one plain registration
# for THIS checkout in the installer's exact output format. Install
# publishes nothing, so it must record no claim, and a later revert
# must leave the user's registration alone.
CHT41="$TMP/cht41"; mkdir -p "$CHT41"
python3 - "$CHT41/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"description":"user hooks t4","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMT41=$(sha256sum "$CHT41/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT41" bash "$INSTALL" --hooks >"$TMP/t41a.log" 2>&1; check "1de6t4-1 no-op first install over an already-satisfying user registration exits 0" $?
[[ $(sha256sum "$CHT41/hooks.json" | cut -d' ' -f1) == "$SUMT41" ]]; check "1de6t4-1 install published nothing (hooks.json byte-identical)" $?
[[ ! -e "$CHT41/.braind-codex-hooks-state.json" ]]; check "1de6t4-1 no-publish install recorded NO hook ownership state (no claim)" $?
CODEX_HOME="$CHT41" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t41b.log" 2>&1; check "1de6t4-1 revert after the no-op install exits 0" $?
[[ $(sha256sum "$CHT41/hooks.json" | cut -d' ' -f1) == "$SUMT41" && $(managed_count "$CHT41/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t4-1 revert PRESERVED the never-published user registration byte-identical" $?

# ---------- 1de6t4-2: changing a protected hook's matcher keeps it undeletable ----------
# The resume timeout-17 copy is recorded protected. The user then
# removes the installer's default hook and changes ONLY the protected
# copy's matcher to compact. Its definition still matches the
# protected record and differs from the owned one, so rollback must
# preserve it instead of taking the sole occurrence as owned.
CHT42="$TMP/cht42"
CODEX_HOME="$CHT42" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT42/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT42" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} and (e.get("hook") or {}).get("timeout")==17 for e in s.get("protected",[])), s' "$CHT42/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t4-2 setup: resume timeout-17 occurrence recorded protected" $?
python3 - "$CHT42/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
s["hooks"]["SessionStart"][0]["matcher"]="compact"
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT42" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t42.log" 2>&1; check "1de6t4-2 rollback after the protected matcher change exits 0" $?
python3 - "$CHT42/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==1 and g[0].get("matcher")=="compact" and len(g[0].get("hooks",[]))==1 and g[0]["hooks"][0].get("timeout")==17, g
PY
check "1de6t4-2 rollback PRESERVED the matcher-changed protected timeout-17 hook (never ours to delete)" $?

# ---------- 1de6t4-3: two exact protected matches refuse, never list order ----------
# The protected resume timeout-17 hook sits FIRST, beside an audit
# hook. The user then gives the installer's own hook the same matcher
# and timeout, so two occurrences match the protected record exactly
# but removing one or the other changes different user entries.
CHT43="$TMP/cht43"
CODEX_HOME="$CHT43" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT43/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17},{"type":"command","command":"/tools/audit-t4.sh"}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT43" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} and (e.get("hook") or {}).get("timeout")==17 for e in s.get("protected",[])), s' "$CHT43/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t4-3 setup: resume timeout-17 occurrence beside audit recorded protected" $?
python3 - "$CHT43/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
for g in s["hooks"]["SessionStart"]:
    if "matcher" not in g and len(g.get("hooks",[]))==1 and "timeout" not in g["hooks"][0]:
        g["matcher"]="resume"; g["hooks"][0]["timeout"]=17
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT43=$(sha256sum "$CHT43/hooks.json" | cut -d' ' -f1); SUMT43S=$(sha256sum "$CHT43/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT43" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t43.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t4-3 rollback REFUSED when two exact protected matches have different removal effects" $?
python3 - "$CHT43/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g[0]["hooks"])==2 and g[0]["hooks"][1]["command"]=="/tools/audit-t4.sh", g
PY
AUDITIDX=$?
[[ $(sha256sum "$CHT43/hooks.json" | cut -d' ' -f1) == "$SUMT43" && $(sha256sum "$CHT43/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT43S" && $(managed_count "$CHT43/hooks.json" braind-session-start.sh) == 2 && $AUDITIDX -eq 0 ]]; check "1de6t4-3 refusal kept BOTH matches, the audit hook at its index, and the ownership record byte-identical" $?

# ---------- 1de6t4-4: legacy dedup exception covers sole-hook groups only ----------
# No ownership record; TWO unfiltered groups each hold a checkout's
# plain command followed by its own audit hook. The legacy duplicate
# exception (t2-6) covers duplicate groups containing ONLY the hook,
# so first install must refuse rather than erase checkout B's entry
# and shift its audit hook.
CHT44="$TMP/cht44"; mkdir -p "$CHT44"
python3 - "$CHT44/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd_a=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
cmd_b='"/other/clients/codex/hooks/scripts/braind-session-start.sh"'
doc={"hooks":{"SessionStart":[
 {"hooks":[{"type":"command","command":cmd_a},{"type":"command","command":"/tools/audit-a.sh"}]},
 {"hooks":[{"type":"command","command":cmd_b},{"type":"command","command":"/tools/audit-b.sh"}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
SUMT44=$(sha256sum "$CHT44/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT44" bash "$INSTALL" --hooks >"$TMP/t44.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t4-4 first --hooks REFUSED over duplicate plain registrations in MIXED user groups" $?
python3 - "$CHT44/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==2 and [h["command"] for h in g[1]["hooks"]][1]=="/tools/audit-b.sh", g
PY
AUDITB=$?
[[ $(sha256sum "$CHT44/hooks.json" | cut -d' ' -f1) == "$SUMT44" && $(managed_count "$CHT44/hooks.json" braind-session-start.sh) == 2 && $AUDITB -eq 0 ]]; check "1de6t4-4 refusal preserved BOTH checkout registrations and both audit positions byte-identical" $?
[[ ! -e "$CHT44/.braind-codex-hooks-state.json" && ! -e "$CHT44/hooks.json.bak-braind-hooks" ]]; check "1de6t4-4 refusal recorded no hook ownership and minted no backup" $?

# ---------- 1de6t4-5: stage 1 re-verifies a destination that appears after preflight ----------
# A sitecustomize shim creates skills/learn/SKILL.md with user bytes
# immediately after the agent payload is published (post-preflight).
# The per-file write must re-check that prior state and refuse
# without --force instead of overwriting and claiming it.
RACEPY4="$TMP/racepy4"; mkdir -p "$RACEPY4"
cat > "$RACEPY4/sitecustomize.py" <<'PY'
import os
_real_replace = os.replace
_real_link = os.link
def _inject(dst):
    try:
        d = str(dst)
        if d.endswith("agents/braind-agent.toml"):
            home = os.path.dirname(os.path.dirname(d))
            p = os.path.join(home, "skills", "learn", "SKILL.md")
            if not os.path.lexists(p):
                os.makedirs(os.path.dirname(p), exist_ok=True)
                with open(p, "w") as f:
                    f.write("user learn t4\n")
    except OSError:
        pass
def _patched_replace(src, dst, *a, **k):
    r = _real_replace(src, dst, *a, **k); _inject(dst); return r
def _patched_link(src, dst, *a, **k):
    r = _real_link(src, dst, *a, **k); _inject(dst); return r
os.replace = _patched_replace
os.link = _patched_link
PY
CHT45="$TMP/cht45"
env CODEX_HOME="$CHT45" PYTHONPATH="$RACEPY4" bash "$INSTALL" >"$TMP/t45.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t4-5 stage1 REFUSED when an unmanaged skill file appears after preflight (no --force)" $?
[[ -f "$CHT45/skills/learn/SKILL.md" && $(cat "$CHT45/skills/learn/SKILL.md") == "user learn t4" ]]; check "1de6t4-5 the intervening user file was NOT overwritten with shipped bytes" $?
python3 - "$CHT45/.braind-codex-manifest.json" <<'PY'
import json,os,sys
p=sys.argv[1]
if os.path.exists(p):
    d=json.load(open(p))
    assert "skills/learn/SKILL.md" not in (d.get("files") or {}), d
PY
check "1de6t4-5 manifest does not claim the intervening user file" $?

# ---------- 1de6t5-1: missing final newline must not make a user hook deletable ----------
# The t4-1 fixture without the final newline: the parsed document
# already satisfies the install, so install must publish nothing and
# claim nothing — a formatting-only difference never transfers
# ownership of a pre-existing registration to the installer.
CHT51="$TMP/cht51"; mkdir -p "$CHT51"
python3 - "$CHT51/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"description":"user hooks t5","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2)  # NO trailing newline
PY
SUMT51=$(sha256sum "$CHT51/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT51" bash "$INSTALL" --hooks >"$TMP/t51a.log" 2>&1; check "1de6t5-1 no-op first install over a satisfying user registration without final newline exits 0" $?
[[ $(sha256sum "$CHT51/hooks.json" | cut -d' ' -f1) == "$SUMT51" ]]; check "1de6t5-1 install published nothing (user bytes, missing newline included, byte-identical)" $?
[[ ! -e "$CHT51/.braind-codex-hooks-state.json" ]]; check "1de6t5-1 formatting-only outcome recorded NO hook ownership state (no claim)" $?
CODEX_HOME="$CHT51" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t51b.log" 2>&1; check "1de6t5-1 revert after the formatting-only install exits 0" $?
[[ $(sha256sum "$CHT51/hooks.json" | cut -d' ' -f1) == "$SUMT51" && $(managed_count "$CHT51/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t5-1 revert PRESERVED the user registration byte-identical" $?

# ---------- 1de6t5-2: matcher-only edit of a plain protected hook refuses ----------
# Like t4-2 but both hook definitions are PLAIN: after the installer
# group is removed and the protected copy's matcher changes resume ->
# compact, the sole remaining occurrence fits both histories (the
# protected registration with an edited matcher, or the owned one
# with an edited matcher and the protected copy deleted). Rollback
# must refuse and retain the record instead of deleting it.
CHT52="$TMP/cht52"
CODEX_HOME="$CHT52" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT52/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT52" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} and "timeout" not in (e.get("hook") or {}) for e in s.get("protected",[])), s' "$CHT52/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t5-2 setup: plain resume occurrence recorded protected" $?
python3 - "$CHT52/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
s["hooks"]["SessionStart"][0]["matcher"]="compact"
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT52=$(sha256sum "$CHT52/hooks.json" | cut -d' ' -f1); SUMT52S=$(sha256sum "$CHT52/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT52" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t52.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t5-2 rollback REFUSED when the sole plain occurrence fits both matcher-edited histories" $?
[[ $(sha256sum "$CHT52/hooks.json" | cut -d' ' -f1) == "$SUMT52" && $(sha256sum "$CHT52/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT52S" && $(managed_count "$CHT52/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t5-2 refusal kept the compact hook and the ownership record byte-identical" $?

# ---------- 1de6t5-3: equal GROUP-LOCAL removal results still refuse ----------
# Protected resume group [braind-t17, audit]; installer group
# [audit, braind]. The user then gives the installer copy the same
# matcher and timeout as the protected copy. Removing braind from
# either group leaves [audit] IN THAT GROUP, but the complete event
# arrays differ, so the candidates are not interchangeable.
CHT53="$TMP/cht53"
CODEX_HOME="$CHT53" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT53/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
audit={"type":"command","command":"/tools/audit-t5.sh"}
s["hooks"]["SessionStart"][0]["hooks"]=[audit,{"type":"command","command":cmd}]
s["hooks"]["SessionStart"].insert(0,{"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17},audit]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT53" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} and (e.get("hook") or {}).get("timeout")==17 for e in s.get("protected",[])), s' "$CHT53/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t5-3 setup: resume [braind, audit] occurrence recorded protected" $?
python3 - "$CHT53/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
g=s["hooks"]["SessionStart"][1]; g["matcher"]="resume"; g["hooks"][1]["timeout"]=17
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT53=$(sha256sum "$CHT53/hooks.json" | cut -d' ' -f1); SUMT53S=$(sha256sum "$CHT53/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT53" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t53.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t5-3 rollback REFUSED when group-local removals tie but full event arrays differ" $?
python3 - "$CHT53/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g[0]["hooks"])==2 and g[0]["hooks"][1]["command"]=="/tools/audit-t5.sh", g
PY
AUDIT53=$?
[[ $(sha256sum "$CHT53/hooks.json" | cut -d' ' -f1) == "$SUMT53" && $(sha256sum "$CHT53/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT53S" && $(managed_count "$CHT53/hooks.json" braind-session-start.sh) == 2 && $AUDIT53 -eq 0 ]]; check "1de6t5-3 refusal kept both copies, audit at index 1 of the protected group, and the record byte-identical" $?

# ---------- 1de6t5-4: stage-1 upgrade must not overwrite a post-digest-check edit ----------
# A sitecustomize shim appends a user edit to the installed agent
# immediately after the upgrade publishes its pending manifest for
# that file. Replacement must be conditional on the destination
# still holding the verified bytes: refuse, preserve the edit, and
# leave no pending or settled claim on the new release digest.
RACEPY5="$TMP/racepy5"; mkdir -p "$RACEPY5"
cat > "$RACEPY5/sitecustomize.py" <<'PY'
import json, os
_mode = os.environ.get("BRAIND_TEST_RACE5")
if _mode == "agent-upgrade-edit":
    _real_replace = os.replace
    _done = []
    def _patched_replace(src, dst, *a, **k):
        r = _real_replace(src, dst, *a, **k)
        try:
            d = str(dst)
            if not _done and os.path.basename(d) == ".braind-codex-manifest.json":
                doc = json.load(open(d))
                if "agents/braind-agent.toml" in (doc.get("pending") or {}):
                    _done.append(True)
                    agent = os.path.join(os.path.dirname(d), "agents", "braind-agent.toml")
                    with open(agent, "ab") as f:
                        f.write(b"\n# user edit during upgrade t5\n")
        except Exception:
            pass
        return r
    os.replace = _patched_replace
elif _mode == "agent-link-collision":
    _real_link = os.link
    def _patched_link(src, dst, *a, **k):
        try:
            d = str(dst)
            if d.endswith("agents/braind-agent.toml") and not os.path.lexists(d):
                with open(src, "rb") as f:
                    data = f.read()
                with open(d, "wb") as f:
                    f.write(data)  # byte-identical USER file races in
        except OSError:
            pass
        return _real_link(src, dst, *a, **k)
    os.link = _patched_link
PY
CHT54="$TMP/cht54"
CODEX_HOME="$CHT54" bash "$INSTALL" >/dev/null 2>&1
ALT54="$TMP/alt54checkout"; mkdir -p "$ALT54/clients"; cp -r "$CODEX_DIR" "$ALT54/clients/codex"
printf '\n# release t5\n' >> "$ALT54/clients/codex/agents/braind-agent.toml"
env CODEX_HOME="$CHT54" PYTHONPATH="$RACEPY5" BRAIND_TEST_RACE5=agent-upgrade-edit bash "$ALT54/clients/codex/install.sh" >"$TMP/t54.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t5-4 stage-1 upgrade REFUSED when the agent was edited after its pending manifest (no --force)" $?
grep -q "user edit during upgrade t5" "$CHT54/agents/braind-agent.toml" && ! grep -q "release t5" "$CHT54/agents/braind-agent.toml"; check "1de6t5-4 intervening user edit preserved, release bytes NOT landed" $?
python3 - "$CHT54/.braind-codex-manifest.json" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
mp,root=sys.argv[1:3]; d=json.load(open(mp))
old=hashlib.sha256(open(os.path.join(root,"agents","braind-agent.toml"),"rb").read()).hexdigest()
assert d.get("files",{}).get("agents/braind-agent.toml")==old, d
assert "agents/braind-agent.toml" not in (d.get("pending") or {}), d
PY
check "1de6t5-4 manifest keeps the OLD digest and holds no pending claim for the agent" $?

# ---------- 1de6t5-5: whole-document match cannot prove an unpublished intent ----------
# First install over a user file was interrupted after writing
# intent and before replacing hooks.json; the user then independently
# appended the plain braind group in the same formatting, so the
# whole file digest matches the pending intent exactly. That digest
# proves content, not authorship: recovery must refuse and preserve.
CHT55="$TMP/cht55"; mkdir -p "$CHT55"
python3 - "$CHT55" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json")
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
orig_doc={"description":"user hooks t5-5","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/personal.sh"}]}]}}
orig=(json.dumps(orig_doc,indent=2)+"\n").encode()
final_doc={"description":"user hooks t5-5","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/personal.sh"}]},{"hooks":[{"type":"command","command":cmd}]}]}}
final=(json.dumps(final_doc,indent=2)+"\n").encode()
open(hj,"wb").write(final)
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd},"event_created":False,"hooks_key_created":False,"description_added_sha256":None}
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(final).hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(orig).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
SUMT55=$(sha256sum "$CHT55/hooks.json" | cut -d' ' -f1); SUMT55S=$(sha256sum "$CHT55/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT55" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t55.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t5-5 rollback REFUSED (whole-document digest match does not prove the installer published it)" $?
[[ $(sha256sum "$CHT55/hooks.json" | cut -d' ' -f1) == "$SUMT55" && $(sha256sum "$CHT55/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT55S" && $(managed_count "$CHT55/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHT55/hooks.json" "/tools/personal.sh") == yes ]]; check "1de6t5-5 user-added group and personal hook preserved, intent retained byte-identical" $?

# ---------- 1de6t5-6: failed stage-1 link leaves no pending claim ----------
# A byte-identical user agent file appears at the no-overwrite link.
# Install refuses and preserves it; the failed file's pending claim
# must be cancelled so neither a direct uninstall nor a retry can
# ever delete it as installer-owned.
CHT56="$TMP/cht56"
env CODEX_HOME="$CHT56" PYTHONPATH="$RACEPY5" BRAIND_TEST_RACE5=agent-link-collision bash "$INSTALL" >"$TMP/t56a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t5-6 stage-1 install REFUSED at the byte-identical link collision" $?
cmp -s "$CODEX_DIR/agents/braind-agent.toml" "$CHT56/agents/braind-agent.toml"; check "1de6t5-6 colliding user agent file preserved byte-identical" $?
python3 - "$CHT56/.braind-codex-manifest.json" <<'PY'
import json,os,sys
p=sys.argv[1]
if os.path.exists(p):
    d=json.load(open(p))
    assert "agents/braind-agent.toml" not in (d.get("files") or {}), d
    assert "agents/braind-agent.toml" not in (d.get("pending") or {}), d
PY
check "1de6t5-6 manifest holds NO settled or pending claim on the colliding file" $?
CODEX_HOME="$CHT56" bash "$INSTALL" --uninstall --stage 1 >"$TMP/t56b.log" 2>&1; check "1de6t5-6 direct stage-1 uninstall after the collision exits 0" $?
cmp -s "$CODEX_DIR/agents/braind-agent.toml" "$CHT56/agents/braind-agent.toml"; check "1de6t5-6 direct uninstall PRESERVED the colliding user file" $?
CODEX_HOME="$CHT56" bash "$INSTALL" >"$TMP/t56c.log" 2>&1; check "1de6t5-6 retry install after the collision exits 0" $?
CODEX_HOME="$CHT56" bash "$INSTALL" --uninstall --stage 1 >"$TMP/t56d.log" 2>&1; check "1de6t5-6 stage-1 uninstall after retry exits 0" $?
cmp -s "$CODEX_DIR/agents/braind-agent.toml" "$CHT56/agents/braind-agent.toml"; check "1de6t5-6 retry+uninstall still PRESERVED the colliding user file (kept unowned)" $?

# ---------- 1de6t6-1: adding a description must not claim a pre-existing hook ----------
# No record; hooks.json holds ONLY this checkout's plain registration,
# with NO description. Install adds the description (metadata only)
# and leaves the registration unchanged — that must never convert a
# pre-existing user registration into an installer-owned one.
CHT61="$TMP/cht61"; mkdir -p "$CHT61"
python3 - "$CHT61/hooks.json" "$CODEX_DIR" <<'PY'
import json,os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc={"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT61" bash "$INSTALL" --hooks >"$TMP/t61a.log" 2>&1; check "1de6t6-1 install adding only a description over a satisfying user hook exits 0" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert not (s.get("installed") or []), s' "$CHT61/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t6-1 description-only install recorded NO owned registration" $?
CODEX_HOME="$CHT61" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t61b.log" 2>&1; check "1de6t6-1 revert after the description-only install exits 0" $?
python3 - "$CHT61/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==1 and len(g[0].get("hooks",[]))==1, g
PY
check "1de6t6-1 revert PRESERVED the pre-existing user registration (group not emptied)" $?

# ---------- 1de6t6-2: clearing a protected hook's matcher makes rollback refuse ----------
# A plain resume copy is recorded protected. Removing the installer
# group and CLEARING the protected copy's matcher leaves a sole
# survivor indistinguishable from the owned copy: deleting the
# protected copy and editing it lead to the same configuration, so
# rollback must refuse and retain the record. Variant: matcher
# cleared AND timeout changed on the protected copy alike.
for VAR6 in clear cleartimeout; do
  CHT62="$TMP/cht62$VAR6"
  CODEX_HOME="$CHT62" bash "$INSTALL" --hooks >/dev/null 2>&1
  python3 - "$CHT62/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  CODEX_HOME="$CHT62" bash "$INSTALL" --hooks >/dev/null 2>&1
  python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert any(e.get("group_base")=={"matcher":"resume"} for e in s.get("protected",[])), s' "$CHT62/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t6-2 ($VAR6) setup: plain resume occurrence recorded protected" $?
  python3 - "$CHT62/hooks.json" "$VAR6" <<'PY'
import json,sys
p,var=sys.argv[1:3]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
del s["hooks"]["SessionStart"][0]["matcher"]
if var=="cleartimeout":
    s["hooks"]["SessionStart"][0]["hooks"][0]["timeout"]=99
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  SUMT62=$(sha256sum "$CHT62/hooks.json" | cut -d' ' -f1); SUMT62S=$(sha256sum "$CHT62/.braind-codex-hooks-state.json" | cut -d' ' -f1)
  CODEX_HOME="$CHT62" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t62$VAR6.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-2 ($VAR6) rollback REFUSED when the protected matcher was cleared (survivor fits both histories)" $?
  [[ $(sha256sum "$CHT62/hooks.json" | cut -d' ' -f1) == "$SUMT62" && $(sha256sum "$CHT62/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT62S" && $(managed_count "$CHT62/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t6-2 ($VAR6) refusal kept the surviving hook and the ownership record byte-identical" $?
done

# ---------- 1de6t6-3: rollback must not select the first of two identical MIXED groups ----------
# The installed group gains a user audit hook and is refreshed; the
# user then prepends a copy of that ENTIRE group. The groups are
# identical but mixed (outside the sole-hook legacy exception):
# removing braind from one or the other changes different positions,
# so rollback must refuse instead of first-wins.
CHT63="$TMP/cht63"
CODEX_HOME="$CHT63" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT63/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"][0]["hooks"].append({"type":"command","command":"/tools/audit"})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT63" bash "$INSTALL" --hooks >"$TMP/t63a.log" 2>&1; check "1de6t6-3 reinstall over the mixed installed group exits 0" $?
python3 - "$CHT63/hooks.json" <<'PY'
import copy,json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"].insert(0,copy.deepcopy(s["hooks"]["SessionStart"][0]))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT63=$(sha256sum "$CHT63/hooks.json" | cut -d' ' -f1); SUMT63S=$(sha256sum "$CHT63/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT63" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t63b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-3 rollback REFUSED over two identical MIXED groups (never first-wins)" $?
python3 - "$CHT63/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==2 and [h["command"] for h in g[0]["hooks"]][1]=="/tools/audit" and "braind-session-start" in g[0]["hooks"][0]["command"], g
PY
AUDIT63=$?
[[ $(sha256sum "$CHT63/hooks.json" | cut -d' ' -f1) == "$SUMT63" && $(sha256sum "$CHT63/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT63S" && $(managed_count "$CHT63/hooks.json" braind-session-start.sh) == 2 && $AUDIT63 -eq 0 ]]; check "1de6t6-3 refusal kept both mixed groups, audit at hook index 1, and the record byte-identical" $?

# ---------- 1de6t6-4: a user save after the final hooks.json check wins ----------
# A sitecustomize shim writes a user hooks.json at the exact moment
# the installer's final destructive op on hooks.json begins (after
# its last check): replace/link/rename/unlink of that pathname.
# Compare-and-replace must keep the later user save: never
# overwritten on publish, never unlinked on absence-restore.
RACEPY6="$TMP/racepy6"; mkdir -p "$RACEPY6"
cat > "$RACEPY6/sitecustomize.py" <<'PY'
import json, os
_mode6 = os.environ.get("BRAIND_TEST_RACE6")
if _mode6 == "hooks-final-save":
    _done6 = []
    _user_doc = {"description": "user save t6", "hooks": {"SessionStart": [
        {"hooks": [{"type": "command", "command": "/tools/personal-t6.sh"}]}]}}
    def _is_target(p):
        return os.path.basename(str(p)) == "hooks.json"
    def _inject6(path):
        if not _done6:
            _done6.append(True)
            try:
                with open(str(path), "w", encoding="utf-8") as f:
                    json.dump(_user_doc, f, indent=2); f.write("\n")
            except OSError:
                pass
    _r_replace, _r_rename, _r_link, _r_unlink = os.replace, os.rename, os.link, os.unlink
    def _w_replace(src, dst, *a, **k):
        if _is_target(dst): _inject6(dst)
        return _r_replace(src, dst, *a, **k)
    def _w_rename(src, dst, *a, **k):
        if _is_target(src): _inject6(src)
        elif _is_target(dst): _inject6(dst)
        return _r_rename(src, dst, *a, **k)
    def _w_link(src, dst, *a, **k):
        if _is_target(dst): _inject6(dst)
        return _r_link(src, dst, *a, **k)
    def _w_unlink(path, *a, **k):
        if _is_target(path): _inject6(path)
        return _r_unlink(path, *a, **k)
    os.replace, os.rename, os.link, os.unlink = _w_replace, _w_rename, _w_link, _w_unlink
    # The replacement publish is a renameat2 EXCHANGE (1de6t7-1):
    # that syscall is the final destructive op for a present
    # target, so the save lands there too.
    import ctypes
    _real_CDLL6 = ctypes.CDLL
    _real_libc6 = _real_CDLL6(None, use_errno=True)
    _real_syscall6 = _real_libc6.syscall
    _real_syscall6.restype = ctypes.c_long
    def _syscall6(num, a1, a2, a3, a4, flags):
        if flags == 2:
            for _p in (a2, a4):
                try:
                    _s = os.fsdecode(_p)
                except Exception:
                    continue
                if _is_target(_s):
                    _inject6(_s)
                    break
        return _real_syscall6(num, a1, a2, a3, a4, flags)
    class _Proxy6x:
        pass
    def _fake_CDLL6(*a, **k):
        p = _Proxy6x(); p.syscall = _syscall6; return p
    ctypes.CDLL = _fake_CDLL6
elif _mode6 in ("fail-restore", "edit-between-exchanges"):
    import ctypes
    _r_replace6 = os.replace
    _pend_done6 = []
    def _w_replace6(src, dst, *a, **k):
        r = _r_replace6(src, dst, *a, **k)
        try:
            d = str(dst)
            if not _pend_done6 and os.path.basename(d) == ".braind-codex-manifest.json":
                doc = json.load(open(d))
                if "agents/braind-agent.toml" in (doc.get("pending") or {}):
                    _pend_done6.append(True)
                    agent = os.path.join(os.path.dirname(d), "agents", "braind-agent.toml")
                    with open(agent, "ab") as f:
                        f.write(b"\n# user edit one t6\n")
        except Exception:
            pass
        return r
    os.replace = _w_replace6
    _real_CDLL = ctypes.CDLL
    _real_libc = _real_CDLL(None, use_errno=True)
    _real_syscall = _real_libc.syscall
    _real_syscall.restype = ctypes.c_long
    _xcount = [0]
    def _my_syscall(num, a1, a2, a3, a4, flags):
        if flags == 2:
            _xcount[0] += 1
            if _xcount[0] == 2:
                if _mode6 == "fail-restore":
                    ctypes.set_errno(5)
                    return -1
                try:
                    with open(os.fsdecode(a4), "ab") as f:
                        f.write(b"\n# user edit two t6\n")
                except Exception:
                    pass
        return _real_syscall(num, a1, a2, a3, a4, flags)
    class _Proxy6:
        pass
    def _fake_CDLL(*a, **k):
        p = _Proxy6(); p.syscall = _my_syscall; return p
    ctypes.CDLL = _fake_CDLL
PY
# (a) expected-absent first publish
CHT64A="$TMP/cht64a"
env CODEX_HOME="$CHT64A" PYTHONPATH="$RACEPY6" BRAIND_TEST_RACE6=hooks-final-save bash "$INSTALL" --hooks >"$TMP/t64a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-4a first install REFUSED when a user hooks.json lands after the final check" $?
[[ $(has_cmd "$CHT64A/hooks.json" "/tools/personal-t6.sh") == yes && $(managed_count "$CHT64A/hooks.json" braind-session-start.sh) == 0 ]]; check "1de6t6-4a the late user save was NOT overwritten (no managed entry landed over it)" $?
# (b) absence-restoring rollback unlink
CHT64B="$TMP/cht64b"
CODEX_HOME="$CHT64B" bash "$INSTALL" --hooks >/dev/null 2>&1
env CODEX_HOME="$CHT64B" PYTHONPATH="$RACEPY6" BRAIND_TEST_RACE6=hooks-final-save bash "$INSTALL" --uninstall --stage 2 >"$TMP/t64b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-4b rollback REFUSED when a user save lands after the final check (before unlink)" $?
[[ -f "$CHT64B/hooks.json" && $(has_cmd "$CHT64B/hooks.json" "/tools/personal-t6.sh") == yes ]]; check "1de6t6-4b the late user save was NOT unlinked as original absence" $?
# (c) replacement publish over a pre-existing file
CHT64C="$TMP/cht64c"; mkdir -p "$CHT64C"
printf '%s\n' '{"description":"seed t6","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/seed-t6.sh"}]}]}}' > "$CHT64C/hooks.json"
env CODEX_HOME="$CHT64C" PYTHONPATH="$RACEPY6" BRAIND_TEST_RACE6=hooks-final-save bash "$INSTALL" --hooks >"$TMP/t64c.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-4c install REFUSED when a user save lands after the final check (replacement)" $?
[[ $(has_cmd "$CHT64C/hooks.json" "/tools/personal-t6.sh") == yes && $(managed_count "$CHT64C/hooks.json" braind-session-start.sh) == 0 ]]; check "1de6t6-4c the late user save won over the replacement publish" $?

# ---------- 1de6t6-5: a failed agent-upgrade restore keeps the user's only copy ----------
# The t5-4 upgrade race with two harder twists: the restore EXCHANGE
# itself fails, and a second user edit lands between the exchanges.
# The displaced/intervening bytes sit at the temp path after the
# first exchange — cleanup may only unlink a verified disposable.
CHT65="$TMP/cht65"
CODEX_HOME="$CHT65" bash "$INSTALL" >/dev/null 2>&1
ALT65="$TMP/alt65checkout"; mkdir -p "$ALT65/clients"; cp -r "$CODEX_DIR" "$ALT65/clients/codex"
printf '\n# release t6\n' >> "$ALT65/clients/codex/agents/braind-agent.toml"
env CODEX_HOME="$CHT65" PYTHONPATH="$RACEPY6" BRAIND_TEST_RACE6=fail-restore bash "$ALT65/clients/codex/install.sh" >"$TMP/t65a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-5a upgrade failed when the restore exchange errored" $?
grep -rq "user edit one t6" "$CHT65" 2>/dev/null; check "1de6t6-5a the displaced user edit SURVIVES somewhere under the home (recovery copy not unlinked)" $?
grep -qi "recovered\|recovery" "$TMP/t65a.log"; check "1de6t6-5a failure reports the recovery copy" $?
CHT65B="$TMP/cht65b"
CODEX_HOME="$CHT65B" bash "$INSTALL" >/dev/null 2>&1
ALT65B="$TMP/alt65bcheckout"; mkdir -p "$ALT65B/clients"; cp -r "$CODEX_DIR" "$ALT65B/clients/codex"
printf '\n# release t6\n' >> "$ALT65B/clients/codex/agents/braind-agent.toml"
env CODEX_HOME="$CHT65B" PYTHONPATH="$RACEPY6" BRAIND_TEST_RACE6=edit-between-exchanges bash "$ALT65B/clients/codex/install.sh" >"$TMP/t65b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-5b upgrade REFUSED when a second edit lands between the exchanges" $?
grep -q "user edit one t6" "$CHT65B/agents/braind-agent.toml"; check "1de6t6-5b first displaced edit restored at the destination" $?
grep -rq "user edit two t6" "$CHT65B" 2>/dev/null; check "1de6t6-5b the NEWER intervening edit SURVIVES in a recovery copy (not unlinked as disposable)" $?

# ---------- 1de6t6-6: interrupted stage 1 cannot claim an agent it never linked ----------
# The crash state of an older writer: pending digest recorded, the
# link never happened, and the user independently copies the shipped
# agent bytes in. Digest equality alone is not publication evidence.
CHT66="$TMP/cht66"; mkdir -p "$CHT66/agents"
cp "$CODEX_DIR/agents/braind-agent.toml" "$CHT66/agents/braind-agent.toml"
python3 - "$CHT66" "$CODEX_DIR" <<'PY'
import hashlib,json,os,sys
home,root=sys.argv[1:3]
def sha(p): return hashlib.sha256(open(p,"rb").read()).hexdigest()
rel="agents/braind-agent.toml"
doc={"files":{},"pending":{rel:{"sha256":sha(os.path.join(root,rel)),"prior_exists":False,"prior_sha256":None}}}
with open(os.path.join(home,".braind-codex-manifest.json"),"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT66" bash "$INSTALL" --uninstall --stage 1 >"$TMP/t66.log" 2>&1; check "1de6t6-6 direct stage-1 uninstall over an unlinked pending intent exits 0" $?
cmp -s "$CODEX_DIR/agents/braind-agent.toml" "$CHT66/agents/braind-agent.toml"; check "1de6t6-6 the independently copied agent was PRESERVED (no staged-link evidence, no claim)" $?

# ---------- 1de6t6-7: older absent-target hook intent trusts no digest match ----------
# An e9eb-era intent (no staged_target_id) interrupted BEFORE
# publication over an originally ABSENT target; the user then copies
# in bytes matching the intended digest exactly. Prior absence
# cannot identify who created the file: recovery must refuse.
CHT67="$TMP/cht67"; mkdir -p "$CHT67"
python3 - "$CHT67" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json")
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
final=(json.dumps({"description":"d t6","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}},indent=2)+"\n").encode()
open(hj,"wb").write(final)
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd},"event_created":True,"hooks_key_created":True,"description_added_sha256":hashlib.sha256(b"d t6").hexdigest()}
intent={"version":2,"created_hooks_json":True,"installed_sha256":hashlib.sha256(final).hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":False,"prior_target_sha256":None,"legacy_v1":False,"backup_owed":False,"protected":[]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
SUMT67=$(sha256sum "$CHT67/hooks.json" | cut -d' ' -f1); SUMT67S=$(sha256sum "$CHT67/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT67" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t67.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t6-7 rollback REFUSED for an older expected-absent intent with no staged-publication evidence" $?
[[ $(sha256sum "$CHT67/hooks.json" | cut -d' ' -f1) == "$SUMT67" && $(sha256sum "$CHT67/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT67S" && $(managed_count "$CHT67/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t6-7 refusal kept the copied-in file and the intent record byte-identical (no absence restored)" $?

# ---------- 1de6t7 shims: deterministic races for findings 1, 2, 5 ----------
RACEPY7="$TMP/racepy7"; mkdir -p "$RACEPY7"
cat > "$RACEPY7/sitecustomize.py" <<'PY'
import json, os
_mode7 = os.environ.get("BRAIND_TEST_RACE7")
if _mode7 == "fail-hooks-link":
    _r_link7 = os.link
    def _w_link7(src, dst, *a, **k):
        if os.path.basename(str(dst)) == "hooks.json":
            raise OSError(28, "No space left on device (injected t7)")
        return _r_link7(src, dst, *a, **k)
    os.link = _w_link7
elif _mode7 == "rollback-absence-save":
    _r_rename7 = os.rename
    _done7 = []
    def _w_rename7(src, dst, *a, **k):
        r = _r_rename7(src, dst, *a, **k)
        if not _done7 and os.path.basename(str(src)) == "hooks.json":
            _done7.append(True)
            try:
                doc = json.load(open(str(dst)))
                doc.setdefault("hooks", {}).setdefault("SessionStart", []).append(
                    {"hooks": [{"type": "command", "command": "/tools/personal-t7.sh"}]})
                with open(str(src), "w") as f:
                    json.dump(doc, f, indent=2); f.write("\n")
            except Exception:
                pass
        return r
    os.rename = _w_rename7
elif _mode7 in ("stage1-final-save", "stage1-fallback-save"):
    _done7 = []
    def _inject7(path):
        if not _done7 and os.path.basename(str(path)) == "braind-agent.toml":
            _done7.append(True)
            try:
                with open(str(path), "ab") as f:
                    f.write(b"\n# user edit t7 concurrent\n")
            except OSError:
                pass
    _r_unlink7, _r_rename7, _r_replace7 = os.unlink, os.rename, os.replace
    def _w_unlink7(path, *a, **k):
        _inject7(path); return _r_unlink7(path, *a, **k)
    def _w_rename7(src, dst, *a, **k):
        _inject7(src); return _r_rename7(src, dst, *a, **k)
    def _w_replace7(src, dst, *a, **k):
        _inject7(dst); return _r_replace7(src, dst, *a, **k)
    os.unlink, os.rename, os.replace = _w_unlink7, _w_rename7, _w_replace7
    if _mode7 == "stage1-fallback-save":
        import ctypes
        def _syscall7(num, a1, a2, a3, a4, flags):
            if flags == 2:
                ctypes.set_errno(95)  # EOPNOTSUPP: exchange unavailable
                return -1
            raise OSError("unexpected syscall in t7 shim")
        class _Proxy7: pass
        def _fake_CDLL7(*a, **k):
            p = _Proxy7(); p.syscall = _syscall7; return p
        ctypes.CDLL = _fake_CDLL7
PY

# ---------- 1de6t7-1: failed replacement leaves original; retry keeps user hooks ----------
CHT71A="$TMP/cht71a"; mkdir -p "$CHT71A"
printf '%s\n' '{"description":"user t7","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/one-t7.sh"}]},{"hooks":[{"type":"command","command":"/tools/two-t7.sh"}]}]}}' > "$CHT71A/hooks.json"
mv "$CHT71A/hooks.json" "$CHT71A/.hooks.braind-displaced-orphan7.tmp"
SUMT71A=$(sha256sum "$CHT71A/.hooks.braind-displaced-orphan7.tmp" | cut -d' ' -f1)
CODEX_HOME="$CHT71A" bash "$INSTALL" --hooks >"$TMP/t71a.log" 2>&1; check "1de6t7-1a/t8-1 install beside an UNRECORDED displaced-named file exits 0" $?
# Since 1de6t8-1 a displaced-looking filename alone grants no
# reconciliation authority (a user backup satisfies the same
# checks): the orphan is preserved byte-identical and NOT promoted;
# only an intent-recorded displacement reconciles (1de6t8-1d).
[[ -f "$CHT71A/.hooks.braind-displaced-orphan7.tmp" && $(sha256sum "$CHT71A/.hooks.braind-displaced-orphan7.tmp" | cut -d' ' -f1) == "$SUMT71A" && $(managed_count "$CHT71A/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHT71A/hooks.json" "/tools/one-t7.sh") == no ]]; check "1de6t7-1a/t8-1 unrecorded orphan preserved untouched (not promoted by filename; fresh hooks.json carries only the managed hook)" $?
CHT71B="$TMP/cht71b"; mkdir -p "$CHT71B"
printf '%s\n' '{"description":"user t7","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep-t7.sh"}]}]}}' > "$CHT71B/hooks.json"
env CODEX_HOME="$CHT71B" PYTHONPATH="$RACEPY7" BRAIND_TEST_RACE7=fail-hooks-link bash "$INSTALL" --hooks >"$TMP/t71b.log" 2>&1
[[ -f "$CHT71B/hooks.json" && $(has_cmd "$CHT71B/hooks.json" "/tools/keep-t7.sh") == yes ]]; check "1de6t7-1b hooks.json is PRESENT with the user hook after an injected ENOSPC at the final link (never absent)" $?
CODEX_HOME="$CHT71B" bash "$INSTALL" --hooks >"$TMP/t71b2.log" 2>&1; check "1de6t7-1b plain retry after the failed replacement exits 0" $?
[[ $(has_cmd "$CHT71B/hooks.json" "/tools/keep-t7.sh") == yes && $(managed_count "$CHT71B/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t7-1b retry kept the user hook and installed the managed one" $?

# ---------- 1de6t7-2: absence rollback must verify the surviving target ----------
CHT72="$TMP/cht72"
CODEX_HOME="$CHT72" bash "$INSTALL" --hooks >/dev/null 2>&1
env CODEX_HOME="$CHT72" PYTHONPATH="$RACEPY7" BRAIND_TEST_RACE7=rollback-absence-save bash "$INSTALL" --uninstall --stage 2 >"$TMP/t72a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t7-2 rollback REFUSED when a save lands in the absence window (no false absence-restored success)" $?
[[ -f "$CHT72/hooks.json" && $(has_cmd "$CHT72/hooks.json" "/tools/personal-t7.sh") == yes && $(managed_count "$CHT72/hooks.json" braind-session-start.sh) == 1 && -f "$CHT72/.braind-codex-hooks-state.json" ]]; check "1de6t7-2 surviving document and ownership record retained for resolution" $?
CODEX_HOME="$CHT72" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t72b.log" 2>&1; check "1de6t7-2 retry rollback exits 0" $?
[[ $(has_cmd "$CHT72/hooks.json" "/tools/personal-t7.sh") == yes && $(managed_count "$CHT72/hooks.json" braind-session-start.sh) == 0 ]]; check "1de6t7-2 retry removed ONLY the managed registration from the surviving document" $?

# ---------- 1de6t7-3: spelling normalization must not claim a user command ----------
for VAR7 in trailspace singlequote; do
  CHT73="$TMP/cht73$VAR7"; mkdir -p "$CHT73"
  python3 - "$CHT73/hooks.json" "$CODEX_DIR" "$VAR7" <<'PY'
import json,os,sys
p,root,var=sys.argv[1:4]
path=os.path.join(root,"hooks","scripts","braind-session-start.sh")
cmd=path+" " if var=="trailspace" else "'"+path+"'"
doc={"description":"user desc t7","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
with open(p,"w") as f: json.dump(doc,f,indent=2); f.write("\n")
PY
  SUMT73=$(sha256sum "$CHT73/hooks.json" | cut -d' ' -f1)
  CODEX_HOME="$CHT73" bash "$INSTALL" --hooks >"$TMP/t73$VAR7.log" 2>&1; check "1de6t7-3 ($VAR7) install over an equivalent user spelling exits 0" $?
  [[ $(sha256sum "$CHT73/hooks.json" | cut -d' ' -f1) == "$SUMT73" ]]; check "1de6t7-3 ($VAR7) raw spelling preserved byte-identical (no normalization rewrite)" $?
  CODEX_HOME="$CHT73" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t73u$VAR7.log" 2>&1
  [[ $(managed_count "$CHT73/hooks.json" braind-session-start.sh) == 1 && $(sha256sum "$CHT73/hooks.json" | cut -d' ' -f1) == "$SUMT73" ]]; check "1de6t7-3 ($VAR7) uninstall PRESERVED the user registration (never made deletable)" $?
done

# ---------- 1de6t7-4: edited protected registration is undeletable-by-us ----------
# A: resume/timeout-17 protected copy; installer group removed, matcher
# changed to compact, timeout removed (survivor hook now equals the
# owned hook definition but its COMPLETE registration matches neither).
CHT74A="$TMP/cht74a"
CODEX_HOME="$CHT74A" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT74A/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT74A" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT74A/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
s["hooks"]["SessionStart"][0]["matcher"]="compact"
del s["hooks"]["SessionStart"][0]["hooks"][0]["timeout"]
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT74A=$(sha256sum "$CHT74A/hooks.json" | cut -d' ' -f1); SUMT74AS=$(sha256sum "$CHT74A/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT74A" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t74a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t7-4a rollback REFUSED over the edited protected copy (complete registration matches neither record)" $?
[[ $(sha256sum "$CHT74A/hooks.json" | cut -d' ' -f1) == "$SUMT74A" && $(sha256sum "$CHT74A/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT74AS" && $(managed_count "$CHT74A/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t7-4a edited compact registration and record kept byte-identical" $?
# B: plain resume protected copy; installer group removed, matcher
# cleared, and a NEW identical registration added in the same group so
# the occurrence count stays constant (2) — the shrunken-pool guard
# alone must not be the only thing standing between us and deletion.
CHT74B="$TMP/cht74b"
CODEX_HOME="$CHT74B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT74B/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
CODEX_HOME="$CHT74B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT74B/hooks.json" <<'PY'
import copy,json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
g=s["hooks"]["SessionStart"][0]; del g["matcher"]
g["hooks"].append(copy.deepcopy(g["hooks"][0]))
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT74B=$(sha256sum "$CHT74B/hooks.json" | cut -d' ' -f1); SUMT74BS=$(sha256sum "$CHT74B/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHT74B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t74b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t7-4b rollback REFUSED when the count stays constant but a protected registration is unresolved" $?
[[ $(sha256sum "$CHT74B/hooks.json" | cut -d' ' -f1) == "$SUMT74B" && $(sha256sum "$CHT74B/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT74BS" && $(managed_count "$CHT74B/hooks.json" braind-session-start.sh) == 2 ]]; check "1de6t7-4b both surviving registrations and the record kept byte-identical" $?

# ---------- 1de6t7-5: stage-1 uninstall / upgrade fallback vs concurrent save ----------
CHT75A="$TMP/cht75a"
CODEX_HOME="$CHT75A" bash "$INSTALL" >/dev/null 2>&1
env CODEX_HOME="$CHT75A" PYTHONPATH="$RACEPY7" BRAIND_TEST_RACE7=stage1-final-save bash "$INSTALL" --uninstall --stage 1 >"$TMP/t75a.log" 2>&1
[[ -f "$CHT75A/agents/braind-agent.toml" ]] && grep -q "user edit t7 concurrent" "$CHT75A/agents/braind-agent.toml"; check "1de6t7-5a stage-1 uninstall PRESERVED the agent bytes saved after its digest check (compare-and-delete)" $?
grep -q "braind-agent.toml" "$TMP/t75a.log" || [[ -f "$CHT75A/.braind-codex-manifest.json" ]]; check "1de6t7-5a the kept agent is reported or still manifest-tracked (not silently dropped)" $?
CHT75B="$TMP/cht75b"
CODEX_HOME="$CHT75B" bash "$INSTALL" >/dev/null 2>&1
ALT75="$TMP/alt75checkout"; mkdir -p "$ALT75/clients"; cp -r "$CODEX_DIR" "$ALT75/clients/codex"
printf '\n# release t7\n' >> "$ALT75/clients/codex/agents/braind-agent.toml"
env CODEX_HOME="$CHT75B" PYTHONPATH="$RACEPY7" BRAIND_TEST_RACE7=stage1-fallback-save bash "$ALT75/clients/codex/install.sh" >"$TMP/t75b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t7-5b upgrade via the no-exchange fallback REFUSED when a save lands after its digest check" $?
grep -q "user edit t7 concurrent" "$CHT75B/agents/braind-agent.toml" && ! grep -q "release t7" "$CHT75B/agents/braind-agent.toml"; check "1de6t7-5b the concurrent save won over the fallback replacement (release bytes not published over it)" $?

# ---------- 1de6t7-6: description-only install is idempotent, exact-byte revertible ----------
CHT76="$TMP/cht76"; mkdir -p "$CHT76"
python3 - "$CHT76/hooks.json" "$CODEX_DIR" <<'PY'
import os,shlex,sys
p,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
open(p,"w").write('{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":'+__import__("json").dumps(cmd)+'}]}]}}\n')
PY
SUMT76=$(sha256sum "$CHT76/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT76" bash "$INSTALL" --hooks >"$TMP/t76a.log" 2>&1; check "1de6t7-6 first description-only install exits 0" $?
[[ $(sha256sum "$CHT76/hooks.json" | cut -d' ' -f1) == "$SUMT76" ]]; check "1de6t7-6 first install left the satisfied document byte-identical (no metadata added to a no-own merge)" $?
CODEX_HOME="$CHT76" bash "$INSTALL" --hooks >"$TMP/t76b.log" 2>&1; check "1de6t7-6 immediate identical reinstall exits 0 (idempotent)" $?
[[ $(sha256sum "$CHT76/hooks.json" | cut -d' ' -f1) == "$SUMT76" ]]; check "1de6t7-6 reinstall still byte-identical" $?
CODEX_HOME="$CHT76" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t76c.log" 2>&1; check "1de6t7-6 stage-2 rollback after description-only installs exits 0" $?
[[ $(sha256sum "$CHT76/hooks.json" | cut -d' ' -f1) == "$SUMT76" && $(managed_count "$CHT76/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t7-6 rollback restored the EXACT prior bytes (user registration intact, no added description)" $?
CODEX_HOME="$CHT76" bash "$INSTALL" --hooks >"$TMP/t76d.log" 2>&1; check "1de6t7-6 install after the rollback exits 0 (cycle is clean)" $?
# Pre-broken state from the older writer: description already added,
# protective record owns nothing but names the registration protected.
CHT76B="$TMP/cht76b"; mkdir -p "$CHT76B"
python3 - "$CHT76B" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
desc=json.load(open(os.path.join(root,"hooks","hooks.json")))["description"]
doc={"description":desc,"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
raw=(json.dumps(doc,indent=2)+"\n").encode(); open(os.path.join(home,"hooks.json"),"wb").write(raw)
sha=hashlib.sha256(raw).hexdigest()
prot={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":False,"group_base":{},"hook":{"type":"command","command":cmd}}
st={"version":2,"created_hooks_json":False,"installed_sha256":sha,"intended_exists":True,"installed":[],"protected":[prot],"settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":sha,"legacy_v1":False,"backup_owed":False,"staged_target_id":None}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(st,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT76B" bash "$INSTALL" --hooks >"$TMP/t76e.log" 2>&1; check "1de6t7-6 install over the older description-only protective record exits 0 (no false different-checkout refusal)" $?
[[ $(managed_count "$CHT76B/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t7-6 the protected registration was satisfied in place, not duplicated" $?
CODEX_HOME="$CHT76B" bash "$INSTALL" --hooks >"$TMP/t76f.log" 2>&1; check "1de6t7-6 second install over that record also exits 0" $?

# ---------- 1de6t8 shims: deterministic races/faults for findings 2 and 4 ----------
RACEPY8="$TMP/racepy8"; mkdir -p "$RACEPY8"
cat > "$RACEPY8/sitecustomize.py" <<'PY'
import json, os
_mode8 = os.environ.get("BRAIND_TEST_RACE8")
if _mode8 == "replace-save-after-exchange":
    _r_unlink8 = os.unlink
    _done8 = []
    def _w_unlink8(path, *a, **k):
        _bn = os.path.basename(str(path))
        _prior = None
        if not _done8 and _bn.startswith(".hooks.braind-") \
                and not _bn.startswith(".hooks.braind-displaced-") \
                and _bn.endswith(".tmp"):
            try:
                _prior = open(str(path), "rb").read()
            except OSError:
                _prior = None
        r = _r_unlink8(path, *a, **k)
        if _prior is not None and not _done8:
            _done8.append(True)
            try:
                doc = json.loads(_prior)
                doc.setdefault("hooks", {}).setdefault("SessionStart", []).append(
                    {"hooks": [{"type": "command", "command": "/tools/personal-t8.sh"}]})
                _tgt = os.path.join(os.path.dirname(str(path)), "hooks.json")
                with open(_tgt, "w") as f:
                    json.dump(doc, f, indent=2); f.write("\n")
            except Exception:
                pass
        return r
    os.unlink = _w_unlink8
elif _mode8 == "fallback-link-enospc":
    import ctypes
    def _syscall8(num, a1, a2, a3, a4, flags):
        if flags == 2:
            ctypes.set_errno(95)  # EOPNOTSUPP: exchange unavailable
            return -1
        raise OSError("unexpected syscall in t8 shim")
    class _Proxy8: pass
    def _fake_CDLL8(*a, **k):
        p = _Proxy8(); p.syscall = _syscall8; return p
    ctypes.CDLL = _fake_CDLL8
    _r_link8 = os.link
    def _w_link8(src, dst, *a, **k):
        if os.path.basename(str(dst)) == "hooks.json":
            _marker = os.environ.get("BRAIND_T8_MARKER")
            if _marker:
                with open(_marker, "a") as f:
                    f.write("fired\n")
            raise OSError(28, "No space left on device (injected t8)")
        return _r_link8(src, dst, *a, **k)
    os.link = _w_link8
PY

# ---------- 1de6t8-1: uninstall never promotes/deletes user files by filename ----------
# No ownership record and no hooks.json: a user backup that merely
# MATCHES the displaced-temp filename shape is not installer state.
CHT81A="$TMP/cht81a"; mkdir -p "$CHT81A"
printf '%s\n' '{"description":"my backup t8","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/backup-t8.sh"}]}]}}' > "$CHT81A/.hooks.braind-displaced-my-backup.tmp"
SUMT81A=$(sha256sum "$CHT81A/.hooks.braind-displaced-my-backup.tmp" | cut -d' ' -f1)
CODEX_HOME="$CHT81A" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t81a.log" 2>&1
[[ ! -e "$CHT81A/hooks.json" && -f "$CHT81A/.hooks.braind-displaced-my-backup.tmp" && $(sha256sum "$CHT81A/.hooks.braind-displaced-my-backup.tmp" | cut -d' ' -f1) == "$SUMT81A" ]]; check "1de6t8-1a unrecorded displaced-named user backup NOT promoted to hooks.json (kept byte-identical, no hooks.json created)" $?
# Beside an identical hooks.json the backup is still the user's file.
CHT81B="$TMP/cht81b"; mkdir -p "$CHT81B"
cp "$CHT81A/.hooks.braind-displaced-my-backup.tmp" "$CHT81B/hooks.json"
cp "$CHT81A/.hooks.braind-displaced-my-backup.tmp" "$CHT81B/.hooks.braind-displaced-my-backup.tmp"
CODEX_HOME="$CHT81B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t81b.log" 2>&1
[[ -f "$CHT81B/.hooks.braind-displaced-my-backup.tmp" && $(sha256sum "$CHT81B/.hooks.braind-displaced-my-backup.tmp" | cut -d' ' -f1) == "$SUMT81A" && -f "$CHT81B/hooks.json" ]]; check "1de6t8-1b byte-identical unrecorded backup beside hooks.json NOT deleted" $?
# An empty matching file is likewise preserved.
CHT81C="$TMP/cht81c"; mkdir -p "$CHT81C"; : > "$CHT81C/.hooks.braind-displaced-empty.tmp"
CODEX_HOME="$CHT81C" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t81c.log" 2>&1
[[ -f "$CHT81C/.hooks.braind-displaced-empty.tmp" ]]; check "1de6t8-1c empty displaced-named user file NOT deleted" $?
# A RECORDED displaced document (name + inode in the pending intent)
# still reconciles: restored to hooks.json, then merged normally.
CHT81D="$TMP/cht81d"; mkdir -p "$CHT81D"
printf '%s\n' '{"description":"user t8","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/one-t8.sh"}]},{"hooks":[{"type":"command","command":"/tools/two-t8.sh"}]}]}}' > "$CHT81D/.hooks.braind-displaced-recorded8.tmp"
python3 - "$CHT81D" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; name=".hooks.braind-displaced-recorded8.tmp"; p=os.path.join(home,name)
raw=open(p,"rb").read(); st=os.lstat(p)
intent={"version":2,"created_hooks_json":False,
 "installed_sha256":hashlib.sha256(b"unpublished intended t8").hexdigest(),
 "intended_exists":True,"installed":[],"settled":False,"prior_state":None,
 "prior_target_exists":True,"prior_target_sha256":hashlib.sha256(raw).hexdigest(),
 "legacy_v1":False,"backup_owed":False,"protected":[],"staged_target_id":None,
 "staged_target_name":None,"displaced_target_name":name,
 "displaced_target_id":[st.st_dev, st.st_ino]}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT81D" bash "$INSTALL" --hooks >"$TMP/t81d.log" 2>&1; check "1de6t8-1d install over a RECORDED displaced document exits 0" $?
[[ $(has_cmd "$CHT81D/hooks.json" "/tools/one-t8.sh") == yes && $(has_cmd "$CHT81D/hooks.json" "/tools/two-t8.sh") == yes && $(managed_count "$CHT81D/hooks.json" braind-session-start.sh) == 1 && ! -e "$CHT81D/.hooks.braind-displaced-recorded8.tmp" ]]; check "1de6t8-1d recorded displaced document restored and merged (both user hooks kept, managed added)" $?

# ---------- 1de6t8-2: replacement rollback verifies the surviving document ----------
CHT82="$TMP/cht82"; mkdir -p "$CHT82"
printf '%s\n' '{"description":"user t8","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/mine-t8.sh"}]}]}}' > "$CHT82/hooks.json"
CODEX_HOME="$CHT82" bash "$INSTALL" --hooks >/dev/null 2>&1
env CODEX_HOME="$CHT82" PYTHONPATH="$RACEPY8" BRAIND_TEST_RACE8=replace-save-after-exchange bash "$INSTALL" --uninstall --stage 2 >"$TMP/t82a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t8-2 replacement rollback REFUSED when an editor save lands right after the exchange (no settled-empty false success)" $?
[[ $(managed_count "$CHT82/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHT82/hooks.json" "/tools/mine-t8.sh") == yes && $(has_cmd "$CHT82/hooks.json" "/tools/personal-t8.sh") == yes ]]; check "1de6t8-2 surviving document preserved whole (managed + both user hooks still registered)" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is False, s' "$CHT82/.braind-codex-hooks-state.json" 2>/dev/null; check "1de6t8-2 ownership NOT retired: the pending intent is retained for reconciliation" $?
CODEX_HOME="$CHT82" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t82b.log" 2>&1; check "1de6t8-2 retry rollback exits 0" $?
[[ $(managed_count "$CHT82/hooks.json" braind-session-start.sh) == 0 && $(has_cmd "$CHT82/hooks.json" "/tools/mine-t8.sh") == yes && $(has_cmd "$CHT82/hooks.json" "/tools/personal-t8.sh") == yes ]]; check "1de6t8-2 retry removed ONLY the managed registration from the surviving document" $?

# ---------- 1de6t8-3: protected hook edited into the owned form is ambiguous ----------
# History A: installer group removed; the protected resume/timeout-17
# registration is edited (matcher cleared, timeout removed) into the
# exact owned form. History B (control): only the protected group is
# removed. Both converge on byte-identical hooks.json + records, so
# BOTH rollbacks must refuse — edit history wins over content match.
for HIST8 in a b; do
  CHT83="$TMP/cht83$HIST8"
  CODEX_HOME="$CHT83" bash "$INSTALL" --hooks >/dev/null 2>&1
  python3 - "$CHT83/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); cmd=s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
s["hooks"]["SessionStart"].append({"matcher":"resume","hooks":[{"type":"command","command":cmd,"timeout":17}]})
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  CODEX_HOME="$CHT83" bash "$INSTALL" --hooks >/dev/null 2>&1
  if [[ "$HIST8" == a ]]; then
    python3 - "$CHT83/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")=="resume"]
del s["hooks"]["SessionStart"][0]["matcher"]
del s["hooks"]["SessionStart"][0]["hooks"][0]["timeout"]
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  else
    python3 - "$CHT83/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p))
s["hooks"]["SessionStart"]=[g for g in s["hooks"]["SessionStart"] if g.get("matcher")!="resume"]
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  fi
done
cmp -s "$TMP/cht83a/hooks.json" "$TMP/cht83b/hooks.json" && python3 -c 'import json,sys; a=json.load(open(sys.argv[1])); b=json.load(open(sys.argv[2])); a.pop("published_target_id",None); b.pop("published_target_id",None); assert a==b, (a,b)' "$TMP/cht83a/.braind-codex-hooks-state.json" "$TMP/cht83b/.braind-codex-hooks-state.json"; check "1de6t8-3 the edited-protected and deleted-protected histories really are byte-identical in file and record content (only each home's own publication inode legitimately differs, 9f8c-4)" $?
for HIST8 in a b; do
  CHT83="$TMP/cht83$HIST8"
  SUMT83=$(sha256sum "$CHT83/hooks.json" | cut -d' ' -f1); SUMT83S=$(sha256sum "$CHT83/.braind-codex-hooks-state.json" | cut -d' ' -f1)
  CODEX_HOME="$CHT83" bash "$INSTALL" --uninstall --stage 2 >"$TMP/t83$HIST8.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t8-3 history $HIST8 rollback REFUSED (sole survivor could be the edited protected registration)" $?
  [[ $(sha256sum "$CHT83/hooks.json" | cut -d' ' -f1) == "$SUMT83" && $(sha256sum "$CHT83/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMT83S" && $(managed_count "$CHT83/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t8-3 history $HIST8 surviving registration and record kept byte-identical" $?
done

# ---------- 1de6t8-4: fallback publication failure leaves the original in place ----------
CHT84="$TMP/cht84"
CODEX_HOME="$CHT84" bash "$INSTALL" >/dev/null 2>&1
printf '%s\n' '{"description":"user t8","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep-t8.sh"}]}]}}' > "$CHT84/hooks.json"
SUMT84=$(sha256sum "$CHT84/hooks.json" | cut -d' ' -f1); : > "$TMP/t84.marker"
env CODEX_HOME="$CHT84" PYTHONPATH="$RACEPY8" BRAIND_TEST_RACE8=fallback-link-enospc BRAIND_T8_MARKER="$TMP/t84.marker" bash "$INSTALL" --hooks >"$TMP/t84a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t8-4/9f8c-1 install with exchange unavailable REFUSED before any unsafe fallback link/unlink" $?
grep -qi "renameat2\|atomic exchange" "$TMP/t84a.log" && [[ ! -s "$TMP/t84.marker" ]]; check "1de6t8-4/9f8c-1 refusal names the missing safe exchange and never reached the hooks.json link (marker unfired)" $?
[[ -f "$CHT84/hooks.json" && $(sha256sum "$CHT84/hooks.json" | cut -d' ' -f1) == "$SUMT84" ]]; check "1de6t8-4 hooks.json PRESENT with the exact original bytes immediately after the failure (never absent)" $?
CODEX_HOME="$CHT84" bash "$INSTALL" --hooks >"$TMP/t84b.log" 2>&1; check "1de6t8-4 plain retry after clearing the fault exits 0" $?
[[ $(has_cmd "$CHT84/hooks.json" "/tools/keep-t8.sh") == yes && $(managed_count "$CHT84/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t8-4 retry kept the user hook and installed the managed one" $?

# ---------- 1de6t8-5: recovery verifies the displaced document before settling ----------
# Craft the post-exchange crash state: hooks.json IS the staged inode
# with the intended bytes, but the staged temp path still holds the
# displaced document — an intervening user save (extra hook) that the
# exchange displaced and nobody verified. Recovery must not settle
# silently: the displaced save is preserved as a recovery copy and
# reported via a refusal; the next retry then settles cleanly.
CHT85="$TMP/cht85"; mkdir -p "$CHT85"
printf '%s\n' '{"description":"user t8","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/seed-t8.sh"}]}]}}' > "$CHT85/hooks.json"
cp "$CHT85/hooks.json" "$TMP/t85-seed.json"
CODEX_HOME="$CHT85" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHT85" "$TMP/t85-seed.json" <<'PY'
import hashlib,json,os,sys
home,seedp=sys.argv[1:3]; hj=os.path.join(home,"hooks.json"); sp=os.path.join(home,".braind-codex-hooks-state.json")
settled=json.load(open(sp)); seed=open(seedp,"rb").read()
disp_doc=json.loads(seed)
disp_doc["hooks"]["SessionStart"].append({"hooks":[{"type":"command","command":"/tools/intervening-t8.sh"}]})
name=".hooks.braind-craft8.tmp"
with open(os.path.join(home,name),"w") as f: json.dump(disp_doc,f,indent=2); f.write("\n")
tst=os.lstat(hj)
intent=dict(settled)
intent.update({"settled":False,"prior_state":None,"prior_target_exists":True,
 "prior_target_sha256":hashlib.sha256(seed).hexdigest(),
 "staged_target_id":[tst.st_dev, tst.st_ino],"staged_target_name":name,
 "displaced_target_name":None,"displaced_target_id":None})
with open(sp,"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT85" bash "$INSTALL" --hooks >"$TMP/t85a.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t8-5 recovery REFUSED to settle the exchange before checking the displaced document" $?
grep -lq "intervening-t8" "$CHT85"/hooks.json.braind-recovered* 2>/dev/null; check "1de6t8-5 the displaced intervening save is preserved at a named recovery copy (not dropped in a temp)" $?
[[ ! -e "$CHT85/.hooks.braind-craft8.tmp" && $(managed_count "$CHT85/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHT85/hooks.json" "/tools/seed-t8.sh") == yes ]]; check "1de6t8-5 staged temp consumed by the recovery copy; active hooks.json untouched" $?
CODEX_HOME="$CHT85" bash "$INSTALL" --hooks >"$TMP/t85b.log" 2>&1; check "1de6t8-5 retry after the displaced save was surfaced exits 0" $?

# ---------- 1de6t8-6: stale protected record must not satisfy stage 2 ----------
# The older description-only protective record names the plain
# registration protected; the user then narrows it to resume-only.
# A resume-only registration cannot provide the unfiltered
# SessionStart behavior stage 2 ships: reinstall must preserve it
# and refuse, exactly as the same file does in a fresh home.
CHT86="$TMP/cht86"; mkdir -p "$CHT86"
python3 - "$CHT86" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
desc=json.load(open(os.path.join(root,"hooks","hooks.json")))["description"]
doc={"description":desc,"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":cmd}]}]}}
raw=(json.dumps(doc,indent=2)+"\n").encode(); open(os.path.join(home,"hooks.json"),"wb").write(raw)
sha=hashlib.sha256(raw).hexdigest()
prot={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":False,"group_base":{},"hook":{"type":"command","command":cmd}}
st={"version":2,"created_hooks_json":False,"installed_sha256":sha,"intended_exists":True,"installed":[],"protected":[prot],"settled":True,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":sha,"legacy_v1":False,"backup_owed":False,"staged_target_id":None}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(st,f,indent=2); f.write("\n")
PY
CODEX_HOME="$CHT86" bash "$INSTALL" --hooks >"$TMP/t86a.log" 2>&1; check "1de6t8-6 setup: install over the satisfied protected record exits 0" $?
python3 - "$CHT86/hooks.json" <<'PY'
import json,sys
p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"][0]["matcher"]="resume"
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUMT86=$(sha256sum "$CHT86/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHT86" bash "$INSTALL" --hooks >"$TMP/t86b.log" 2>&1; [[ $? -ne 0 ]]; check "1de6t8-6 reinstall REFUSED: the resume-only registration does not satisfy stage 2 despite the stale protected record" $?
[[ $(sha256sum "$CHT86/hooks.json" | cut -d' ' -f1) == "$SUMT86" && $(managed_count "$CHT86/hooks.json" braind-session-start.sh) == 1 ]]; check "1de6t8-6 resume-only user registration preserved byte-identical, not duplicated" $?

# ---------- 9f8c shims: deterministic races for the fresh-review findings ----------
RACEPY9="$TMP/racepy9"; mkdir -p "$RACEPY9"
cat > "$RACEPY9/sitecustomize.py" <<'PY'
import json, os
_mode9 = os.environ.get("BRAIND_TEST_RACE9")
if _mode9 == "fallback-unlink-save":
    import ctypes
    def _syscall9(num, a1, a2, a3, a4, flags):
        if flags == 2:
            ctypes.set_errno(95)
            return -1
        raise OSError("unexpected syscall in t9 shim")
    class _Proxy9: pass
    def _fake_CDLL9(*a, **k):
        p = _Proxy9(); p.syscall = _syscall9; return p
    ctypes.CDLL = _fake_CDLL9
    _r_unlink9, _r_replace9 = os.unlink, os.replace
    _done9 = []
    def _w_unlink9(path, *a, **k):
        if not _done9 and os.path.basename(str(path)) == "hooks.json":
            _done9.append(True)
            _tmp9 = str(path) + ".newsave9.tmp"
            with open(_tmp9, "w") as f:
                json.dump({"description": "new save 9", "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "/tools/new-save-9.sh"}]}]}}, f, indent=2)
                f.write("\n")
            _r_replace9(_tmp9, str(path))
        return _r_unlink9(path, *a, **k)
    os.unlink = _w_unlink9
elif _mode9 == "fail-absent-link":
    _r_link9 = os.link
    def _w_link9(src, dst, *a, **k):
        if os.path.basename(str(dst)) == "hooks.json":
            raise OSError(28, "No space left on device (injected t9)")
        return _r_link9(src, dst, *a, **k)
    os.link = _w_link9
elif _mode9 == "retire-restore-save":
    _r_replace9 = os.replace
    _done9 = []
    def _w_replace9(src, dst, *a, **k):
        if not _done9 and os.path.basename(str(dst)) == ".braind-codex-hooks-state.json":
            _done9.append(True)
            _saved9 = os.environ.get("BRAIND_T9_SAVED")
            if _saved9:
                with open(_saved9, "rb") as f:
                    _b9 = f.read()
                with open(os.path.join(os.path.dirname(str(dst)), "hooks.json"), "wb") as f:
                    f.write(_b9)
        return _r_replace9(src, dst, *a, **k)
    os.replace = _w_replace9
elif _mode9 == "absent-retire-save":
    _r_unlink9 = os.unlink
    _done9 = []
    def _w_unlink9(path, *a, **k):
        if not _done9 and os.path.basename(str(path)) == ".braind-codex-hooks-state.json":
            _done9.append(True)
            with open(os.path.join(os.path.dirname(str(path)), "hooks.json"), "w") as f:
                json.dump({"description": "appeared 9", "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "/tools/appeared-9.sh"}]}]}}, f, indent=2)
                f.write("\n")
        return _r_unlink9(path, *a, **k)
    os.unlink = _w_unlink9
PY

# ---------- 9f8c-1: publication fallback must not unlink a newer user save ----------
CHN91="$TMP/chn91"; mkdir -p "$CHN91"
printf '%s\n' '{"description":"user 9","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/orig-9.sh"}]}]}}' > "$CHN91/hooks.json"
env CODEX_HOME="$CHN91" PYTHONPATH="$RACEPY9" BRAIND_TEST_RACE9=fallback-unlink-save bash "$INSTALL" --hooks >"$TMP/n91a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-1 install with no safe exchange REFUSED instead of unlinking the checked target" $?
[[ -f "$CHN91/hooks.json" && $(has_cmd "$CHN91/hooks.json" "/tools/orig-9.sh") == yes && $(managed_count "$CHN91/hooks.json" braind-session-start.sh) == 0 ]]; check "9f8c-1 the original (or newer saved) document survives the refused fallback, unpublished managed hook absent" $?
[[ ! -e "$CHN91/.braind-codex-hooks-state.json" ]]; check "9f8c-1/9 refused fallback left NO unpublished ownership intent (first install)" $?
CODEX_HOME="$CHN91" bash "$INSTALL" --hooks >"$TMP/n91b.log" 2>&1; check "9f8c-1 plain retry exits 0" $?
[[ $(managed_count "$CHN91/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8c-1 retry installed the managed hook" $?

# ---------- 9f8c-2: lone command match must not make an edited registration deletable ----------
for VAR9 in matcher timeout; do
  CHN92="$TMP/chn92$VAR9"
  CODEX_HOME="$CHN92" bash "$INSTALL" --hooks >/dev/null 2>&1
  python3 - "$CHN92/hooks.json" "$VAR9" <<'PY'
import json,sys
p,var=sys.argv[1:3]; s=json.load(open(p)); g=s["hooks"]["SessionStart"][0]
if var=="matcher": g["matcher"]="resume"
else: g["hooks"][0]["timeout"]=17
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
  SUMN92=$(sha256sum "$CHN92/hooks.json" | cut -d' ' -f1); SUMN92S=$(sha256sum "$CHN92/.braind-codex-hooks-state.json" | cut -d' ' -f1)
  CODEX_HOME="$CHN92" bash "$INSTALL" --hooks >"$TMP/n92i$VAR9.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-2 ($VAR9) reinstall REFUSED over the edited sole registration (cannot satisfy stage 2 by claiming it)" $?
  CODEX_HOME="$CHN92" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n92u$VAR9.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-2 ($VAR9) rollback REFUSED over the edited sole registration" $?
  [[ $(sha256sum "$CHN92/hooks.json" | cut -d' ' -f1) == "$SUMN92" && $(sha256sum "$CHN92/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMN92S" && $(managed_count "$CHN92/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8c-2 ($VAR9) edited registration and record preserved byte-identical" $?
done

# ---------- 9f8c-3: first-install and legacy paths must not infer ownership from shape ----------
CHN93="$TMP/chn93"; mkdir -p "$CHN93"
printf '%s\n' '{"description":"user 9","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"\"/prev/checkout/clients/codex/hooks/scripts/braind-session-start.sh\""},{"type":"command","command":"/tools/keep-9.sh"}]}]}}' > "$CHN93/hooks.json"
SUMN93=$(sha256sum "$CHN93/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN93" bash "$INSTALL" --hooks >"$TMP/n93a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-3 first install REFUSED the conflicting unrecorded previous-checkout registration (shape is not ownership)" $?
[[ $(sha256sum "$CHN93/hooks.json" | cut -d' ' -f1) == "$SUMN93" && $(has_cmd "$CHN93/hooks.json" "/prev/checkout/") == yes && ! -e "$CHN93/.braind-codex-hooks-state.json" && ! -e "$CHN93/hooks.json.bak-braind-hooks" ]]; check "9f8c-3 refusal preserved the previous-checkout registration and recorded nothing" $?
CHN93B="$TMP/chn93b"; mklegacy "$CHN93B" pristine
python3 -c 'import sys; p=sys.argv[1]; b=open(p,"rb").read(); assert b.endswith(b"\n"); open(p,"wb").write(b[:-1])' "$CHN93B/hooks.json"
SUMN93B=$(sha256sum "$CHN93B/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN93B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n93b.log" 2>&1
[[ -f "$CHN93B/hooks.json" ]]; check "9f8c-3 v1 document missing its final newline is NOT pristine historical output: file preserved, absence not restored" $?
[[ $(sha256sum "$CHN93B/hooks.json" | cut -d' ' -f1) == "$SUMN93B" && $(managed_count "$CHN93B/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8ct3-3 edited legacy document preserved IN FULL (newline-stripped bytes byte-identical, hook NOT removed either)" $?

# ---------- 9f8c-4: settled ownership must not transfer to a byte-identical replacement ----------
CHN94="$TMP/chn94"
CODEX_HOME="$CHN94" bash "$INSTALL" --hooks >/dev/null 2>&1
INO94=$(stat -c %i "$CHN94/hooks.json")
cp "$CHN94/hooks.json" "$CHN94/.replacement-9.tmp"; mv "$CHN94/.replacement-9.tmp" "$CHN94/hooks.json"
[[ $(stat -c %i "$CHN94/hooks.json") != "$INO94" ]]; check "9f8c-4 setup: byte-identical replacement really is a different inode" $?
SUMN94=$(sha256sum "$CHN94/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN94" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n94.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-1 rollback REFUSED over the byte-identical replacement (its registration is its own, byte equality transfers no ownership)" $?
[[ -f "$CHN94/hooks.json" ]]; check "9f8c-4 rollback PRESERVED the byte-identical replacement file (no whole-file deletion by digest alone)" $?
[[ $(sha256sum "$CHN94/hooks.json" | cut -d' ' -f1) == "$SUMN94" && $(managed_count "$CHN94/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8ct3-1 replacement remains BYTE-FOR-BYTE intact (registration kept, no merged removal)" $?

# ---------- 9f8c-5: ambiguous duplicates never select the first occurrence ----------
CHN95="$TMP/chn95"
CODEX_HOME="$CHN95" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import copy,json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].insert(0,copy.deepcopy(s["hooks"]["SessionStart"][0])); json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHN95/hooks.json"
SUMN95=$(sha256sum "$CHN95/hooks.json" | cut -d' ' -f1); SUMN95S=$(sha256sum "$CHN95/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHN95" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n95a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-5 rollback REFUSED over identical sole-hook duplicate groups (user-prepended copy)" $?
[[ $(sha256sum "$CHN95/hooks.json" | cut -d' ' -f1) == "$SUMN95" && $(sha256sum "$CHN95/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMN95S" && $(managed_count "$CHN95/hooks.json" braind-session-start.sh) == 2 ]]; check "9f8c-5 both duplicate groups and the record preserved" $?
CHN95B="$TMP/chn95b"
CODEX_HOME="$CHN95B" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 -c 'import copy,json,sys; p=sys.argv[1]; s=json.load(open(p)); g=s["hooks"]["SessionStart"][0]; g["hooks"].append(copy.deepcopy(g["hooks"][0])); json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHN95B/hooks.json"
SUMN95B=$(sha256sum "$CHN95B/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN95B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n95b.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-5 rollback REFUSED over adjacent duplicates in one group even though either removal leaves the same bytes" $?
[[ $(sha256sum "$CHN95B/hooks.json" | cut -d' ' -f1) == "$SUMN95B" && $(managed_count "$CHN95B/hooks.json" braind-session-start.sh) == 2 ]]; check "9f8c-5 adjacent duplicates preserved byte-identical" $?

# ---------- 9f8c-6: partial recovery record grants no authority by name alone ----------
CHN96="$TMP/chn96"; mkdir -p "$CHN96"
printf '%s\n' '{"description":"my file 9","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/mine-9.sh"}]}]}}' > "$CHN96/.hooks.braind-displaced-user9.tmp"
python3 - "$CHN96" <<'PY'
import hashlib,json,os,sys
home=sys.argv[1]; name=".hooks.braind-displaced-user9.tmp"; raw=open(os.path.join(home,name),"rb").read()
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(b"unpublished 9").hexdigest(),"intended_exists":True,"installed":[],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(raw).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[],"staged_target_id":None,"staged_target_name":None,"displaced_target_name":name,"displaced_target_id":None}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
SUMN96=$(sha256sum "$CHN96/.hooks.braind-displaced-user9.tmp" | cut -d' ' -f1); SUMN96S=$(sha256sum "$CHN96/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHN96" bash "$INSTALL" --hooks >"$TMP/n96.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-6 partial record (displaced name, null identity) REFUSED before touching any path" $?
[[ ! -e "$CHN96/hooks.json" && $(sha256sum "$CHN96/.hooks.braind-displaced-user9.tmp" | cut -d' ' -f1) == "$SUMN96" && $(sha256sum "$CHN96/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUMN96S" ]]; check "9f8c-6 named user file NOT promoted or deleted; partial record retained byte-identical" $?

# ---------- 9f8c-7: recovery reconciles the staged/displaced document on the prior-bytes branch ----------
CHN97="$TMP/chn97"; mkdir -p "$CHN97"
printf '%s\n' '{"description":"prior 9","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/prior-9.sh"}]}]}}' > "$CHN97/hooks.json"
printf '%s\n' '{"description":"displaced 9","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/displaced-9.sh"}]}]}}' > "$CHN97/.hooks.braind-stage9.tmp"
python3 - "$CHN97" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json"); name=".hooks.braind-stage9.tmp"
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd}}
stt=os.lstat(os.path.join(home,name))
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(b"intended unpublished 9").hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(open(hj,"rb").read()).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[],"staged_target_id":[stt.st_dev,stt.st_ino],"staged_target_name":name,"displaced_target_name":None,"displaced_target_id":None}
with open(os.path.join(home,".braind-codex-hooks-state.json"),"w") as f: json.dump(intent,f,indent=2); f.write("\n")
PY
SUMN97=$(sha256sum "$CHN97/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN97" bash "$INSTALL" --hooks >"$TMP/n97a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-7 recovery REFUSED to forget the displaced document when hooks.json returned to prior bytes" $?
grep -lq "displaced-9" "$CHN97"/hooks.json.braind-recovered* 2>/dev/null; check "9f8c-7 differing displaced bytes surfaced at a named recovery copy" $?
[[ $(sha256sum "$CHN97/hooks.json" | cut -d' ' -f1) == "$SUMN97" && -f "$CHN97/.braind-codex-hooks-state.json" ]]; check "9f8c-7 active prior document untouched and intent retained on the refusal" $?
CODEX_HOME="$CHN97" bash "$INSTALL" --hooks >"$TMP/n97b.log" 2>&1; check "9f8c-7 retry after the displaced document was surfaced exits 0" $?

# ---------- 9f8c-8: rollback retirement is bound to a fresh read ----------
CHN98="$TMP/chn98"
CODEX_HOME="$CHN98" bash "$INSTALL" --hooks >/dev/null 2>&1
cp "$CHN98/hooks.json" "$TMP/n98-saved.json"
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"]=[{"hooks":[{"type":"command","command":"/tools/foreign-9.sh"}]}]; json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHN98/hooks.json"
env CODEX_HOME="$CHN98" PYTHONPATH="$RACEPY9" BRAIND_TEST_RACE9=retire-restore-save BRAIND_T9_SAVED="$TMP/n98-saved.json" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n98a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-8 already-gone rollback REFUSED when an editor restores the owned hook before retirement lands" $?
[[ $(managed_count "$CHN98/hooks.json" braind-session-start.sh) == 1 ]] && python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert len(s.get("installed") or [])==1, s' "$CHN98/.braind-codex-hooks-state.json" 2>/dev/null; check "9f8c-8 surviving owned registration stays registered AND ownership was not retired from the stale read" $?
CODEX_HOME="$CHN98" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n98b.log" 2>&1; check "9f8c-8 retry rollback exits 0" $?
[[ ! -e "$CHN98/hooks.json" || $(managed_count "$CHN98/hooks.json" braind-session-start.sh) == 0 ]]; check "9f8c-8 retry actually removed the owned registration (absence restored for the pristine installer-created document)" $?
CHN98B="$TMP/chn98b"
CODEX_HOME="$CHN98B" bash "$INSTALL" --hooks >/dev/null 2>&1
rm "$CHN98B/hooks.json"
env CODEX_HOME="$CHN98B" PYTHONPATH="$RACEPY9" BRAIND_TEST_RACE9=absent-retire-save bash "$INSTALL" --uninstall --stage 2 >"$TMP/n98c.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-8 absent-target rollback REFUSED when a hooks.json appears before the record is deleted" $?
[[ $(has_cmd "$CHN98B/hooks.json" "/tools/appeared-9.sh") == yes && -f "$CHN98B/.braind-codex-hooks-state.json" ]]; check "9f8c-8 appeared document preserved and ownership record restored/retained" $?

# ---------- 9f8c-9: known pre-publication failure leaves no intent ----------
CHN99="$TMP/chn99"
env CODEX_HOME="$CHN99" PYTHONPATH="$RACEPY9" BRAIND_TEST_RACE9=fail-absent-link bash "$INSTALL" --hooks >"$TMP/n99a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8c-9 first install REFUSED on injected link failure before publication" $?
[[ ! -e "$CHN99/hooks.json" && ! -e "$CHN99/.braind-codex-hooks-state.json" ]]; check "9f8c-9 immediately after the failure: no hooks.json and NO pending ownership intent" $?
CODEX_HOME="$CHN99" bash "$INSTALL" --hooks >"$TMP/n99b.log" 2>&1; check "9f8c-9 plain retry exits 0" $?

# ---------- 9f8c-10: stage 1 prunes only the directory inode it created ----------
CHN910="$TMP/chn910"
CODEX_HOME="$CHN910" bash "$INSTALL" >/dev/null 2>&1
mv "$CHN910/skills/learn" "$CHN910/skills/learn-moved-aside"; mkdir "$CHN910/skills/learn"
INO910=$(stat -c %i "$CHN910/skills/learn")
CODEX_HOME="$CHN910" bash "$INSTALL" --uninstall --stage 1 >"$TMP/n910a.log" 2>&1; check "9f8c-10 stage-1 uninstall exits 0" $?
[[ -d "$CHN910/skills/learn" && $(stat -c %i "$CHN910/skills/learn") == "$INO910" && -f "$CHN910/skills/learn-moved-aside/SKILL.md" ]]; check "9f8c-10 user-created replacement directory at the recorded path PRESERVED (same inode), moved-aside original kept" $?
[[ ! -e "$CHN910/skills/attach/SKILL.md" ]]; check "9f8c-10 other managed copies still removed" $?
CHN910B="$TMP/chn910b"; mkdir -p "$CHN910B/agents"
printf '%s\n' '{"files":{},"created_dirs":["agents"]}' > "$CHN910B/.braind-codex-manifest.json"
CODEX_HOME="$CHN910B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/n910b.log" 2>&1
[[ -d "$CHN910B/agents" ]]; check "9f8c-10 historical pathname-only created_dirs record grants NO pruning (directory preserved)" $?

# ---------- 9f8c turn-3 shims ----------
RACEPY93="$TMP/racepy93"; mkdir -p "$RACEPY93"
cat > "$RACEPY93/sitecustomize.py" <<'PY'
import json, os
_m93 = os.environ.get("BRAIND_TEST_RACE93")
if _m93 == "settle-save":
    _r_rep = os.replace; _n = []
    def _w_rep(src, dst, *a, **k):
        if os.path.basename(str(dst)) == ".braind-codex-hooks-state.json":
            _n.append(1)
            if len(_n) == 2 and os.environ.get("BRAIND_T93_SAVED"):
                with open(os.environ["BRAIND_T93_SAVED"], "rb") as f:
                    _b = f.read()
                _t = os.path.join(os.path.dirname(str(dst)), "hooks.json")
                _tm = _t + ".editor93.tmp"
                with open(_tm, "wb") as f: f.write(_b)
                _r_rep(_tm, _t)
        return _r_rep(src, dst, *a, **k)
    os.replace = _w_rep
elif _m93 == "delete-save":
    _r_un = os.unlink; _d = []
    def _w_un(path, *a, **k):
        if not _d and os.path.basename(str(path)) == ".braind-codex-hooks-state.json" and os.environ.get("BRAIND_T93_SAVED"):
            _d.append(1)
            with open(os.environ["BRAIND_T93_SAVED"], "rb") as f:
                _b = f.read()
            with open(os.path.join(os.path.dirname(str(path)), "hooks.json"), "wb") as f:
                f.write(_b)
        return _r_un(path, *a, **k)
    os.unlink = _w_un
elif _m93 == "exchange-back-fail":
    import ctypes
    _rc = ctypes.CDLL; _libc = _rc(None, use_errno=True)
    _libc.syscall.restype = ctypes.c_long; _cnt = []
    def _sc(num, a1, a2, a3, a4, flags):
        try: _b = os.fsdecode(a4)
        except Exception: _b = ""
        if flags == 2 and _b.endswith("hooks.json"):
            _cnt.append(1)
            if len(_cnt) == 1:
                _tm = _b + ".editor93.tmp"
                with open(_tm, "w") as f:
                    json.dump({"description": "user save 93", "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "/tools/editor-save-93.sh"}]}]}}, f, indent=2)
                    f.write("\n")
                os.replace(_tm, _b)
            elif len(_cnt) == 2:
                ctypes.set_errno(95); return -1
        return _libc.syscall(num, a1, a2, a3, a4, flags)
    class _P93: pass
    def _fake93(*a, **k):
        p = _P93(); p.syscall = _sc; return p
    ctypes.CDLL = _fake93
elif _m93 == "restore-link-fail":
    import ctypes
    _tgt = "skills/learn/SKILL.md"
    _r_ren, _r_link = os.rename, os.link
    _done = set()
    def _save(p):
        with open(str(p), "w") as f: f.write("concurrent save bytes\n")
    def _w_ren(src, dst, *a, **k):
        if str(src).replace("\\", "/").endswith(_tgt) and ".braind-displaced-" in str(dst) and "d" not in _done:
            _done.add("d")
            with open(str(src), "w") as f: f.write("edited displaced bytes\n")
        elif ".braind-displaced-" in str(src) and str(dst).replace("\\", "/").endswith(_tgt) and "r" not in _done:
            _done.add("r"); _save(dst)
        return _r_ren(src, dst, *a, **k)
    def _w_link(src, dst, *a, **k):
        if ".braind-displaced-" in str(src) and str(dst).replace("\\", "/").endswith(_tgt):
            raise OSError(28, "No space left on device (injected t93)")
        return _r_link(src, dst, *a, **k)
    os.rename, os.link = _w_ren, _w_link
    _rc = ctypes.CDLL; _libc = _rc(None, use_errno=True)
    _libc.syscall.restype = ctypes.c_long
    def _sc(num, a1, a2, a3, a4, flags):
        try: _b = os.fsdecode(a4)
        except Exception: _b = ""
        if flags == 1 and _b.replace("\\", "/").endswith(_tgt) and "r" not in _done:
            _done.add("r"); _save(_b)
        return _libc.syscall(num, a1, a2, a3, a4, flags)
    class _P93: pass
    def _fake93(*a, **k):
        p = _P93(); p.syscall = _sc; return p
    ctypes.CDLL = _fake93
elif _m93 == "prune-swap":
    _r_rmdir, _r_ren, _r_mkdir = os.rmdir, os.rename, os.mkdir
    _d = []
    def _inject(p):
        _r_mkdir(p); os.chmod(p, 0o700)
        with open(os.environ["BRAIND_T93_MARKER"], "w") as f:
            f.write(str(os.lstat(p).st_ino))
    def _w_rmdir(path, *a, **k):
        if not _d and str(path).endswith("/skills/learn"):
            _d.append(1); _r_ren(str(path), str(path) + ".orig-aside93"); _inject(str(path))
        return _r_rmdir(path, *a, **k)
    def _w_ren(src, dst, *a, **k):
        if not _d and str(src).endswith("/skills/learn") and "displaced" in str(dst):
            _d.append(1); _r = _r_ren(src, dst, *a, **k); _inject(str(src)); return _r
        return _r_ren(src, dst, *a, **k)
    os.rmdir, os.rename = _w_rmdir, _w_ren
elif _m93 == "mkdir-swap":
    import ctypes
    _r_mkdir, _r_lstat, _r_ren = os.mkdir, os.lstat, os.rename
    _pend = []; _sw = []
    def _swap(p):
        if _sw: return
        _sw.append(1); _r_ren(p, p + "-aside93"); _r_mkdir(p); os.chmod(p, 0o700)
        with open(os.environ["BRAIND_T93_MARKER"], "w") as f:
            f.write(str(_r_lstat(p).st_ino))
    def _w_mkdir(path, *a, **k):
        _r = _r_mkdir(path, *a, **k)
        if str(path).endswith("/agents"): _pend.append(1)
        return _r
    def _w_lstat(path, *a, **k):
        if _pend and str(path).endswith("/agents"):
            _pend.clear(); _swap(str(path))
        return _r_lstat(path, *a, **k)
    os.mkdir, os.lstat = _w_mkdir, _w_lstat
    _rc = ctypes.CDLL; _libc = _rc(None, use_errno=True)
    _libc.syscall.restype = ctypes.c_long
    def _sc(num, a1, a2, a3, a4, flags):
        _r = _libc.syscall(num, a1, a2, a3, a4, flags)
        try: _b = os.fsdecode(a4)
        except Exception: _b = ""
        if _r == 0 and flags == 1 and _b.endswith("/agents"):
            _swap(_b)
        return _r
    class _P93: pass
    def _fake93(*a, **k):
        p = _P93(); p.syscall = _sc; return p
    ctypes.CDLL = _fake93
PY

# ---------- 9f8ct3-2: missing identity fields never authorize removal ----------
CHN932="$TMP/chn932"
CODEX_HOME="$CHN932" bash "$INSTALL" --hooks >/dev/null 2>&1
python3 - "$CHN932" <<'PY'
import json,os,sys
home=sys.argv[1]; sp=os.path.join(home,".braind-codex-hooks-state.json"); hp=os.path.join(home,"hooks.json")
s=json.load(open(sp)); e=s["installed"][0]; e.pop("group_base",None); e.pop("hook",None)
json.dump(s,open(sp,"w"),indent=2); open(sp,"a").write("\n")
d=json.load(open(hp)); g=d["hooks"]["SessionStart"][0]; g["matcher"]="resume"; g["hooks"][0]["timeout"]=17
json.dump(d,open(hp,"w"),indent=2); open(hp,"a").write("\n")
PY
SUM932=$(sha256sum "$CHN932/hooks.json" | cut -d' ' -f1); SUM932S=$(sha256sum "$CHN932/.braind-codex-hooks-state.json" | cut -d' ' -f1)
CODEX_HOME="$CHN932" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n932u.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-2 rollback REFUSED: entry missing group_base+hook cannot authorize removing the matcher/timeout-edited hook" $?
CODEX_HOME="$CHN932" bash "$INSTALL" --hooks >"$TMP/n932i.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-2 reinstall REFUSED over the incomplete identity record too" $?
[[ $(sha256sum "$CHN932/hooks.json" | cut -d' ' -f1) == "$SUM932" && $(sha256sum "$CHN932/.braind-codex-hooks-state.json" | cut -d' ' -f1) == "$SUM932S" && $(managed_count "$CHN932/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8ct3-2 edited hook and record preserved byte-identical (absent fields are not wildcards)" $?

# ---------- 9f8ct3-3: legacy rollback obeys modern ownership rules ----------
CHN933="$TMP/chn933"; mklegacy "$CHN933" pristine
python3 - "$CHN933/hooks.json" <<'PY'
import json,shlex,sys
p=sys.argv[1]; s=json.load(open(p)); tok=shlex.split(s["hooks"]["SessionStart"][0]["hooks"][0]["command"])[0]
s["hooks"]["SessionStart"][0]["hooks"][0]["command"]='"'+tok+'"'
json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")
PY
SUM933=$(sha256sum "$CHN933/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN933" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n933a.log" 2>&1
[[ $(sha256sum "$CHN933/hooks.json" | cut -d' ' -f1) == "$SUM933" && $(managed_count "$CHN933/hooks.json" braind-session-start.sh) == 1 ]]; check "9f8ct3-3 double-quoted command spelling is NOT historical shlex.quote output: document preserved in full, not whole-file deleted" $?
CHN933B="$TMP/chn933b"; mklegacy "$CHN933B" pristine
python3 -c 'import copy,json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].append(copy.deepcopy(s["hooks"]["SessionStart"][0])); json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHN933B/hooks.json"
SUM933B=$(sha256sum "$CHN933B/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN933B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n933b.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-3 ambiguous legacy duplicates REFUSED (not a successful 'no managed entries' no-op)" $?
[[ $(sha256sum "$CHN933B/hooks.json" | cut -d' ' -f1) == "$SUM933B" && $(managed_count "$CHN933B/hooks.json" braind-session-start.sh) == 2 ]]; check "9f8ct3-3 both legacy duplicates preserved byte-identical on the refusal" $?

# ---------- 9f8ct3-4: settlement re-verifies the surviving target ----------
CHN934="$TMP/chn934"; mkdir -p "$CHN934"
printf '%s\n' '{"description":"user 93","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep-93.sh"}]}]}}' > "$CHN934/hooks.json"
CODEX_HOME="$CHN934" bash "$INSTALL" --hooks >/dev/null 2>&1
cp "$CHN934/hooks.json" "$TMP/n934-saved.json"
env CODEX_HOME="$CHN934" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=settle-save BRAIND_T93_SAVED="$TMP/n934-saved.json" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n934a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-4 replacement rollback REFUSED when an editor save lands during write_state_obj settlement" $?
[[ $(managed_count "$CHN934/hooks.json" braind-session-start.sh) == 1 ]] && python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is False, s' "$CHN934/.braind-codex-hooks-state.json" 2>/dev/null; check "9f8ct3-4 surviving hook stays registered and ownership was NOT retired to a settled record" $?
CODEX_HOME="$CHN934" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n934b.log" 2>&1; check "9f8ct3-4 retry rollback exits 0" $?
[[ $(managed_count "$CHN934/hooks.json" braind-session-start.sh) == 0 && $(has_cmd "$CHN934/hooks.json" "/tools/keep-93.sh") == yes ]]; check "9f8ct3-4 retry removed only the managed hook, foreign kept" $?
CHN934B="$TMP/chn934b"
CODEX_HOME="$CHN934B" bash "$INSTALL" --hooks >/dev/null 2>&1
cp "$CHN934B/hooks.json" "$TMP/n934b-saved.json"
env CODEX_HOME="$CHN934B" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=delete-save BRAIND_T93_SAVED="$TMP/n934b-saved.json" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n934c.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-4 whole-file deletion rollback REFUSED when a save lands at delete_state" $?
[[ $(managed_count "$CHN934B/hooks.json" braind-session-start.sh) == 1 && -f "$CHN934B/.braind-codex-hooks-state.json" ]]; check "9f8ct3-4 deletion path: surviving hook and a retained ownership record (not a silent settled absence)" $?
CODEX_HOME="$CHN934B" bash "$INSTALL" --uninstall --stage 2 >"$TMP/n934d.log" 2>&1; check "9f8ct3-4 deletion retry exits 0" $?
[[ -f "$CHN934B/hooks.json" && $(managed_count "$CHN934B/hooks.json" braind-session-start.sh) == 0 ]]; check "9f8ct3-4 deletion retry removed the managed hook and kept the editor-saved replacement file (whole-file absence only for the very published inode)" $?

# ---------- 9f8ct3-5: a failed exchange never settles on retry ----------
CHN935="$TMP/chn935"; mkdir -p "$CHN935"
printf '%s\n' '{"description":"prior 93","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/prior-93.sh"}]}]}}' > "$CHN935/hooks.json"
env CODEX_HOME="$CHN935" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=exchange-back-fail bash "$INSTALL" --hooks >"$TMP/n935a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-5 install REFUSED when the comparison fails and exchange-back also fails" $?
grep -lq "editor-save-93" "$CHN935"/hooks.json.braind-recovered* 2>/dev/null; check "9f8ct3-5 displaced editor save preserved at the recovery copy" $?
CODEX_HOME="$CHN935" bash "$INSTALL" --hooks >"$TMP/n935b.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-5 retry REFUSED while the recorded recovery copy is unreconciled (failed exchange does not settle)" $?
python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); assert s.get("settled") is False, s' "$CHN935/.braind-codex-hooks-state.json" 2>/dev/null && grep -lq "editor-save-93" "$CHN935"/hooks.json.braind-recovered* 2>/dev/null; check "9f8ct3-5 pending intent retained unsettled and the recovery copy still holds the editor save" $?
mv "$CHN935/hooks.json.braind-recovered" "$CHN935/hooks.json"
CODEX_HOME="$CHN935" bash "$INSTALL" --hooks >"$TMP/n935c.log" 2>&1; check "9f8ct3-5 after reconciling the recovery copy back to hooks.json, retry exits 0" $?
[[ $(managed_count "$CHN935/hooks.json" braind-session-start.sh) == 1 && $(has_cmd "$CHN935/hooks.json" "/tools/editor-save-93.sh") == yes ]]; check "9f8ct3-5 reconciled install kept the editor save's hook and installed the managed one" $?

# ---------- 9f8ct3-6: recovery enforces the staged identity at unlink ----------
CHN936="$TMP/chn936"; mkdir -p "$CHN936"
printf '%s\n' '{"description":"prior 93","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/prior93.sh"}]}]}}' > "$CHN936/hooks.json"
python3 - "$CHN936" "$CODEX_DIR" <<'PY'
import hashlib,json,os,shlex,sys
home,root=sys.argv[1:3]; hj=os.path.join(home,"hooks.json"); prior=open(hj,"rb").read()
cmd=shlex.quote(os.path.join(root,"hooks","scripts","braind-session-start.sh"))
doc=json.loads(prior); doc["hooks"]["SessionStart"].append({"hooks":[{"type":"command","command":cmd}]})
intended=(json.dumps(doc,indent=2)+"\n").encode()
name=".hooks.braind-stage93.tmp"; open(os.path.join(home,name),"wb").write(intended)
entry={"script":"braind-session-start.sh","stage":"2","event":"SessionStart","command":cmd,"group_created":True,"group_base":{},"hook":{"type":"command","command":cmd}}
dst=os.lstat(hj)
intent={"version":2,"created_hooks_json":False,"installed_sha256":hashlib.sha256(intended).hexdigest(),"intended_exists":True,"installed":[entry],"settled":False,"prior_state":None,"prior_target_exists":True,"prior_target_sha256":hashlib.sha256(prior).hexdigest(),"legacy_v1":False,"backup_owed":False,"protected":[],"staged_target_id":[dst.st_dev,424242424],"staged_target_name":name,"displaced_target_name":None,"displaced_target_id":None}
json.dump(intent,open(os.path.join(home,".braind-codex-hooks-state.json"),"w"),indent=2)
PY
INO936=$(stat -c %i "$CHN936/.hooks.braind-stage93.tmp"); SUM936=$(sha256sum "$CHN936/hooks.json" | cut -d' ' -f1); SUM936T=$(sha256sum "$CHN936/.hooks.braind-stage93.tmp" | cut -d' ' -f1)
CODEX_HOME="$CHN936" bash "$INSTALL" --hooks >"$TMP/n936.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-6 recovery REFUSED: file at the staged name is not the recorded staged inode" $?
[[ -f "$CHN936/.hooks.braind-stage93.tmp" && $(stat -c %i "$CHN936/.hooks.braind-stage93.tmp") == "$INO936" && $(sha256sum "$CHN936/.hooks.braind-stage93.tmp" | cut -d' ' -f1) == "$SUM936T" && $(sha256sum "$CHN936/hooks.json" | cut -d' ' -f1) == "$SUM936" && -f "$CHN936/.braind-codex-hooks-state.json" ]]; check "9f8ct3-6 independent file at the temp name preserved (same inode+bytes), hooks and intent untouched" $?

# ---------- 9f8ct3-7: stage-1 restore is no-replace ----------
CHN937="$TMP/chn937"
CODEX_HOME="$CHN937" bash "$INSTALL" >/dev/null 2>&1
env CODEX_HOME="$CHN937" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=restore-link-fail bash "$INSTALL" --uninstall --stage 1 >"$TMP/n937.log" 2>&1
[[ $(cat "$CHN937/skills/learn/SKILL.md" 2>/dev/null) == "concurrent save bytes" ]]; check "9f8ct3-7 concurrent save at the restore destination WON (no overwrite by the displaced-file rename)" $?
grep -lq "edited displaced bytes" "$CHN937/skills/learn"/SKILL.md.braind-recovered* 2>/dev/null; check "9f8ct3-7 displaced edited bytes kept at a named recovery copy beside the destination" $?

# ---------- 9f8ct3-8: a refused install does not spend the one-time backup ----------
CHN938="$TMP/chn938"; mkdir -p "$CHN938"
printf '%s\n' '{"description":"seed 93","hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/seed93.sh"}]}]}}' > "$CHN938/hooks.json"
env CODEX_HOME="$CHN938" PYTHONPATH="$RACEPY9" BRAIND_TEST_RACE9=fallback-unlink-save bash "$INSTALL" --hooks >"$TMP/n938a.log" 2>&1; [[ $? -ne 0 ]]; check "9f8ct3-8 refused install (no safe exchange) exits nonzero" $?
[[ ! -e "$CHN938/hooks.json.bak-braind-hooks" ]]; check "9f8ct3-8 refused install did NOT consume the one-time backup name" $?
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["hooks"]["SessionStart"].append({"hooks":[{"type":"command","command":"/tools/edited93.sh"}]}); json.dump(s,open(p,"w"),indent=2); open(p,"a").write("\n")' "$CHN938/hooks.json"
SUM938=$(sha256sum "$CHN938/hooks.json" | cut -d' ' -f1)
CODEX_HOME="$CHN938" bash "$INSTALL" --hooks >"$TMP/n938b.log" 2>&1; check "9f8ct3-8 retry after the user edit exits 0" $?
[[ -f "$CHN938/hooks.json.bak-braind-hooks" && $(sha256sum "$CHN938/hooks.json.bak-braind-hooks" | cut -d' ' -f1) == "$SUM938" ]]; check "9f8ct3-8 backup == the edited document the successful retry actually replaced" $?

# ---------- 9f8ct3-9: directory prune/mkdir identities are atomic ----------
CHN939="$TMP/chn939"
CODEX_HOME="$CHN939" bash "$INSTALL" >/dev/null 2>&1
rm -f "$TMP/n939.marker"
env CODEX_HOME="$CHN939" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=prune-swap BRAIND_T93_MARKER="$TMP/n939.marker" bash "$INSTALL" --uninstall --stage 1 >"$TMP/n939a.log" 2>&1
[[ -f "$TMP/n939.marker" && -d "$CHN939/skills/learn" && $(stat -c %i "$CHN939/skills/learn") == "$(cat "$TMP/n939.marker")" && $(stat -c %a "$CHN939/skills/learn") == 700 ]]; check "9f8ct3-9 empty replacement directory arriving at prune time PRESERVED (prune displaced the recorded inode atomically)" $?
CHN939B="$TMP/chn939b"
rm -f "$TMP/n939b.marker"
env CODEX_HOME="$CHN939B" PYTHONPATH="$RACEPY93" BRAIND_TEST_RACE93=mkdir-swap BRAIND_T93_MARKER="$TMP/n939b.marker" bash "$INSTALL" >"$TMP/n939b.log" 2>&1; check "9f8ct3-9 install with a directory swap at creation time exits 0" $?
[[ -f "$CHN939B/agents/braind-agent.toml" && -f "$TMP/n939b.marker" ]]; check "9f8ct3-9 setup: agent landed and the creation-time swap fired" $?
CODEX_HOME="$CHN939B" bash "$INSTALL" --uninstall --stage 1 >"$TMP/n939c.log" 2>&1
[[ -d "$CHN939B/agents" && $(stat -c %i "$CHN939B/agents") == "$(cat "$TMP/n939b.marker")" && $(stat -c %a "$CHN939B/agents") == 700 ]]; check "9f8ct3-9 swapped-in user agents dir was never recorded as installer-created and survives rollback" $?

# ---------- installer text invariants ----------
grep -q "CODEX_HOME" "$INSTALL"; check "installer target is CODEX_HOME-overridable" $?
! grep -q "AGENTS.md" "$INSTALL" || grep -qi "no AGENTS\|never.*AGENTS\|does not write AGENTS\|writes no AGENTS" "$INSTALL"; check "installer writes no AGENTS.md (any mention is the no-write note)" $?
SRC_BAD=$(grep "dangerously-bypass-hook-trust" "$INSTALL" | grep -vci "never\|scratch" || true)
[[ "$SRC_BAD" == 0 ]]; check "installer source: bypass only in never-live/scratch lines ($SRC_BAD)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
