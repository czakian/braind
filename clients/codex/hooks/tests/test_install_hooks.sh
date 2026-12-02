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
if [[ "${FAKE_FIRE:-0}" == 1 ]]; then
  printf '%s\n' '{"type":"response_item","content_item_kinds":["hooks.additional_context"]}' > "$d/rollout.jsonl"
else
  printf '%s\n' '{"type":"response_item","content_item_kinds":["input_text"]}' > "$d/rollout.jsonl"
fi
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
  SENT_OUT=$(FAKE_FIRE="${FAKE_FIRE:-0}" FAKE_MKTEMP_FAIL="${FAKE_MKTEMP_FAIL:-0}" PATH="$FAKEBIN:$PATH" bash -c "$line; rc=\$?; echo SENTINEL_RC=\$rc; echo SENTINEL_TMP=\$tmp" 2>&1)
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
 {"type":"command","command":"\"/old/checkout/clients/codex/hooks/scripts/braind-session-start.sh\""},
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
[[ $(has_cmd "$HJ" "/old/checkout/") == no ]]; check "stale exact managed entry replaced" $?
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

# ---------- b55f F4: interrupted backup copy must not consume the backup name ----------
CHF4="$TMP/chf4"; mkdir -p "$CHF4"
python3 -c 'import json,sys; json.dump({"description":"x"*3000,"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}},open(sys.argv[1],"w"),indent=2)' "$CHF4/hooks.json"
SEED4=$(sha256sum "$CHF4/hooks.json" | cut -d' ' -f1)
(ulimit -f 1; CODEX_HOME="$CHF4" bash "$INSTALL" --uninstall --stage 2) >"$TMP/f4a.log" 2>&1; [[ $? -ne 0 ]]; check "F4 size-limited first merge attempt fails" $?
[[ $(sha256sum "$CHF4/hooks.json" | cut -d' ' -f1) == "$SEED4" ]]; check "F4 failed attempt left hooks.json untouched" $?
CODEX_HOME="$CHF4" bash "$INSTALL" --uninstall --stage 2 >"$TMP/f4b.log" 2>&1; check "F4 retry exits 0" $?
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
 {"hooks":[{"type":"command","command":"\"/old/checkout/clients/codex/hooks/scripts/braind-session-start.sh\""}]},
 {"matcher":"startup","hooks":[{"type":"command","command":"/tools/foreign.sh"}]},
 {"matcher":"startup","hooks":[]}
]}}
JSON
CODEX_HOME="$CHF7" bash "$INSTALL" --hooks >"$TMP/f7a.log" 2>&1; check "F7 reinstall over managed+foreign+empty groups exits 0" $?
python3 - "$CHF7/hooks.json" <<'PY'
import json,sys
g=json.load(open(sys.argv[1]))["hooks"]["SessionStart"]
assert len(g)==3, f"groups={len(g)}"
assert "braind-session-start.sh" in g[0]["hooks"][0]["command"], g[0]
assert g[1]=={"matcher":"startup","hooks":[{"type":"command","command":"/tools/foreign.sh"}]}, g[1]
assert g[2]=={"matcher":"startup","hooks":[]}, g[2]
PY
check "F7 foreign group stayed at index 1 and empty matcher group survived" $?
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

# ---------- b55f F10: scratch sentinel must prove firing, not parroting ----------
SENT_LINE=$(extract_sentinel "$TMP/s2.log")
[[ "$SENT_LINE" == *"hooks.additional_context"* && "$SENT_LINE" == *sessions* ]]; check "F10 printed verify greps the scratch rollout for hooks.additional_context" $?
[[ "$SENT_LINE" != *"reply with exactly: HOOK-SENTINEL-OK"* ]]; check "F10 printed verify does not ask the model to parrot the sentinel" $?
grep -qi "negative control" "$TMP/s2.log"; check "F10 installer prints a negative-control instruction" $?
FAKE_MKTEMP_FAIL=0 FAKE_FIRE=1 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" == 0 && "$SENT_OUT" == *HOOK-SENTINEL-OK* ]]; check "F10 printed verify passes when the rollout shows the hook fired" $?
FAKE_MKTEMP_FAIL=0 FAKE_FIRE=0 run_sentinel "$TMP/s2.log"
[[ "$SENT_RC" != 0 ]]; check "F10 printed verify FAILS when the hook never fired (negative control)" $?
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

# ---------- installer text invariants ----------
grep -q "CODEX_HOME" "$INSTALL"; check "installer target is CODEX_HOME-overridable" $?
! grep -q "AGENTS.md" "$INSTALL" || grep -qi "no AGENTS\|never.*AGENTS\|does not write AGENTS\|writes no AGENTS" "$INSTALL"; check "installer writes no AGENTS.md (any mention is the no-write note)" $?
SRC_BAD=$(grep "dangerously-bypass-hook-trust" "$INSTALL" | grep -vci "never\|scratch" || true)
[[ "$SRC_BAD" == 0 ]]; check "installer source: bypass only in never-live/scratch lines ($SRC_BAD)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
