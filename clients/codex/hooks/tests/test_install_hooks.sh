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
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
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
printf '[hooks]\n' > "$CH2/config.toml"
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
 {"type":"command","command":"\"$BRAIND_REPO/clients/codex/hooks/scripts/braind-session-start.sh\""}
]}]}}
JSON
CODEX_HOME="$CHL" bash "$INSTALL" --hooks >"$TMP/lit.log" 2>&1; check "literal-ownership install exits 0" $?
KEPT=0
for n in "braind-session-startXsh" "relative/clients" "/workspace//clients" "BRAIND_REPO"; do
  [[ $(has_cmd "$CHL/hooks.json" "$n") == yes ]] || KEPT=1
done
check "all 4 near-miss lookalikes kept as foreign on install" $KEPT
CODEX_HOME="$CHL" bash "$INSTALL" --uninstall >"$TMP/lit2.log" 2>&1; check "literal-ownership uninstall exits 0" $?
KEPT=0
for n in "braind-session-startXsh" "relative/clients" "/workspace//clients" "BRAIND_REPO"; do
  [[ $(has_cmd "$CHL/hooks.json" "$n") == yes ]] || KEPT=1
done
check "all 4 near-miss lookalikes kept as foreign on uninstall" $KEPT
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
[[ $(has_cmd "$CHW/hooks.json" "braind-session-start.sh") == no ]]; check "weird-path uninstall removed managed entry (quoted identity parsed)" $?

# ---------- installer text invariants ----------
grep -q "CODEX_HOME" "$INSTALL"; check "installer target is CODEX_HOME-overridable" $?
! grep -q "AGENTS.md" "$INSTALL" || grep -qi "no AGENTS\|never.*AGENTS\|does not write AGENTS\|writes no AGENTS" "$INSTALL"; check "installer writes no AGENTS.md (any mention is the no-write note)" $?
SRC_BAD=$(grep "dangerously-bypass-hook-trust" "$INSTALL" | grep -vci "never\|scratch" || true)
[[ "$SRC_BAD" == 0 ]]; check "installer source: bypass only in never-live/scratch lines ($SRC_BAD)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
