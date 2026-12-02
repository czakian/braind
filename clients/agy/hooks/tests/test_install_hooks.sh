#!/usr/bin/env bash
# Installer contract tests for clients/agy/install.sh (plan item 30,
# mirroring clients/muse/hooks/tests/test_install_hooks.sh):
# exact managed identity only (named key braind-* AND one shell token
# that is the absolute normalized path under
# clients/agy/hooks/scripts/<managed script>), original backup once,
# selective uninstall, atomic hooks.json write, shell-quoted checkout
# paths, cad-mcp foreign named groups value-equal, dry-run no-write,
# skills copied, mcp_config verified read-only, and the refusals:
# never settings.json / AGENTS.md / GEMINI.md. All paths live in a
# temp AGY_CONFIG_DIR / AGY_SKILLS_DIR — zero live ~/.gemini writes.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
AGY_DIR="$(cd "$HERE/../.." && pwd)"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
CFG="$TMP/config"; SKILLS_DIR="$TMP/skills-dest"
mkdir -p "$CFG"
export AGY_CONFIG_DIR="$CFG" AGY_SKILLS_DIR="$SKILLS_DIR"
HOOKS_FILE="$CFG/hooks.json"
INSTALL="$AGY_DIR/install.sh"
# Every command anywhere in the hooks file (named -> event -> entries).
all_cmds(){ python3 - "$1" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1]))
for name,grp in doc.items():
    if not isinstance(grp,dict): continue
    for ev,entries in grp.items():
        if not isinstance(entries,list): continue
        for h in entries:
            if isinstance(h,dict): print(h.get("command",""))
PY
}
has_cmd(){ [[ $(all_cmds "$HOOKS_FILE" | grep -F -c -- "$1" || true) -gt 0 ]]; }
group_eq(){ # group_eq <file> <key> <expected-json-file>
  python3 - "$1" "$2" "$3" <<'PY'
import json,sys
doc=json.load(open(sys.argv[1])); exp=json.load(open(sys.argv[3]))
sys.exit(0 if doc.get(sys.argv[2])==exp.get(sys.argv[2]) else 1)
PY
}
managed_count(){ # exact managed entries for a script, braind-* keys only
  python3 - "$HOOKS_FILE" "$1" <<'PY'
import json,os,shlex,sys
doc=json.load(open(sys.argv[1])); want=sys.argv[2]; n=0
for name,grp in doc.items():
    if not name.startswith("braind-") or not isinstance(grp,dict): continue
    for entries in grp.values():
        if not isinstance(entries,list): continue
        for h in entries:
            if not isinstance(h,dict): continue
            try: toks=shlex.split(h.get("command",""))
            except ValueError: toks=[]
            if len(toks)==1 and os.path.isabs(toks[0]) and os.path.normpath(toks[0])==toks[0] \
               and toks[0].split("/")[-5:-1]==["clients","agy","hooks","scripts"] \
               and toks[0].split("/")[-1]==want: n+=1
print(n)
PY
}

# --- Seed: cad-mcp foreign groups, a foreign top-level key, mixed
# braind-* groups (same-dir foreign, wrapper, extra-args, unrelated),
# stale exact managed entries, and an exact-managed-shaped command
# under a FOREIGN named key (kept: identity needs braind-* AND token).
cat > "$HOOKS_FILE" <<'JSON'
{"x-foreign-note":"keepme",
 "cad-mcp":{"PreToolUse":[{"type":"command","command":"/opt/cad-mcp/guard.sh","timeout":5}]},
 "eng-guard-pre-tool":{"PreToolUse":[{"type":"command","command":"/opt/cad-mcp/eng-guard-pre-tool.sh --strict","timeout":5}]},
 "eng-guard-session-hint":{"SessionStart":[{"type":"command","command":"/opt/cad-mcp/eng-guard-session-hint.sh"},{"type":"command","command":"\"/workspace/clients/agy/hooks/scripts/braind-session-start.sh\""}]},
 "braind-session-start":{"SessionStart":[
   {"type":"command","command":"\"/old/checkout/clients/agy/hooks/scripts/braind-session-start.sh\"","timeout":10},
   {"type":"command","command":"\"/workspace/clients/agy/hooks/scripts/user-audit.sh\""},
   {"type":"command","command":"my-wrapper /workspace/clients/agy/hooks/scripts/braind-session-start.sh"},
   {"type":"command","command":"\"/workspace/clients/agy/hooks/scripts/braind-session-start.sh\" --extra"},
   {"type":"command","command":"/tools/keep.sh"}]},
 "braind-stop-sweep":{"Stop":[
   {"type":"command","command":"\"/old/checkout/clients/agy/hooks/scripts/braind-stop-sweep.sh\"","timeout":10}]}}
JSON
chmod 640 "$HOOKS_FILE"
cp "$HOOKS_FILE" "$TMP/seed.json"
SEED_SUM=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
# Refusal sentinels: pre-existing settings.json must never be touched.
printf '{"sentinel":true}\n' > "$CFG/settings.json"
SET_SUM=$(md5sum "$CFG/settings.json" | cut -d' ' -f1)
# mcp_config without brains: installer prints the add command, read-only.
printf '{"mcpServers":{"other":{}}}\n' > "$CFG/mcp_config.json"
MCP_SUM=$(md5sum "$CFG/mcp_config.json" | cut -d' ' -f1)
# A foreign skill in the destination must survive the skills copy.
mkdir -p "$SKILLS_DIR/foreign-skill"; printf 'foreign\n' > "$SKILLS_DIR/foreign-skill/SKILL.md"

bash "$INSTALL" --hooks >"$TMP/run1.log" 2>&1; check "install --hooks exits 0 (see run1.log)" $?
has_cmd "user-audit.sh"; check "same-dir foreign script kept" $?
has_cmd "my-wrapper"; check "wrapper around shipped script kept" $?
has_cmd "--extra"; check "extra-args entry kept as foreign" $?
has_cmd "/tools/keep.sh"; check "unrelated hook kept" $?
has_cmd "/old/checkout/"; [[ $? -ne 0 ]]; check "stale exact managed entries replaced" $?
[[ $(managed_count braind-session-start.sh) == 1 ]]; check "exactly one managed SessionStart installed" $?
[[ $(managed_count braind-stop-sweep.sh) == 1 ]]; check "exactly one managed Stop installed (item 29 shipped)" $?
[[ $(managed_count braind-bus-pointer.sh) == 1 ]]; check "exactly one managed bus-pointer SessionStart installed (next item 48)" $?
[[ $(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(list(d["braind-stop-sweep"]))' "$HOOKS_FILE") == "['Stop']" ]]; check "Stop entry under braind-stop-sweep/Stop" $?
group_eq "$HOOKS_FILE" "cad-mcp" "$TMP/seed.json"; check "cad-mcp group value-equal" $?
group_eq "$HOOKS_FILE" "eng-guard-pre-tool" "$TMP/seed.json"; check "eng-guard-pre-tool value-equal" $?
group_eq "$HOOKS_FILE" "eng-guard-session-hint" "$TMP/seed.json"; check "eng-guard-session-hint value-equal (incl. exact-shaped cmd under foreign key)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("x-foreign-note"))' "$HOOKS_FILE") == keepme ]]; check "foreign top-level keys preserved" $?
[[ $(stat -c %a "$HOOKS_FILE") == 640 ]]; check "hooks.json permissions preserved (atomic write)" $?
python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$HOOKS_FILE"; check "hooks.json valid JSON after install" $?
BAK="$HOOKS_FILE.bak-braind-hooks"
[[ -f "$BAK" && $(md5sum "$BAK" | cut -d' ' -f1) == "$SEED_SUM" ]]; check "original backup created once with seed bytes" $?
BAK_SUM=$(md5sum "$BAK" | cut -d' ' -f1)
cmp -s "$AGY_DIR/skills/learn/SKILL.md" "$SKILLS_DIR/learn/SKILL.md"; check "skills copied (learn byte-equal)" $?
[[ -f "$SKILLS_DIR/learned/SKILL.md" ]]; check "alias skills copied (learned)" $?
NSKILLS=$(find "$SKILLS_DIR" -mindepth 1 -maxdepth 1 -type d | wc -l)
SRC_SKILLS=$(find "$AGY_DIR/skills" -mindepth 1 -maxdepth 1 -type d | wc -l)
[[ "$NSKILLS" == $((SRC_SKILLS+1)) ]]; check "all $SRC_SKILLS repo skills + foreign skill present ($NSKILLS)" $?
[[ $(cat "$SKILLS_DIR/foreign-skill/SKILL.md") == foreign ]]; check "foreign skill untouched by copy" $?
grep -q "agy mcp add" "$TMP/run1.log" && grep -q "brains" "$TMP/run1.log"; check "missing brains in mcp_config prints agy mcp add command" $?
[[ $(md5sum "$CFG/mcp_config.json" | cut -d' ' -f1) == "$MCP_SUM" ]]; check "mcp_config never edited (read-only verify)" $?
[[ $(md5sum "$CFG/settings.json" | cut -d' ' -f1) == "$SET_SUM" ]]; check "settings.json never written (refusal)" $?
[[ ! -e "$CFG/AGENTS.md" && ! -e "$CFG/GEMINI.md" && ! -e "$SKILLS_DIR/AGENTS.md" ]]; check "no AGENTS.md/GEMINI.md written (refusal)" $?

# brains present in mcp_config: no add command needed.
printf '{"mcpServers":{"brains":{"command":"braind"}}}\n' > "$CFG/mcp_config.json"
bash "$INSTALL" >"$TMP/run1b.log" 2>&1; check "skills-only reinstall exits 0" $?
grep -q "agy mcp add" "$TMP/run1b.log"; [[ $? -ne 0 ]]; check "brains present: no agy mcp add printed" $?

# Idempotency + backup preservation across reinstall with intervening edit
SUM1=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
bash "$INSTALL" --hooks >"$TMP/run2.log" 2>&1; check "reinstall exits 0" $?
[[ $(md5sum "$HOOKS_FILE" | cut -d' ' -f1) == "$SUM1" ]]; check "reinstall byte-identical (idempotent md5)" $?
python3 -c 'import json,sys; p=sys.argv[1]; d=json.load(open(p)); d["user-group"]={"SessionStart":[{"type":"command","command":"/tools/mine.sh"}]}; json.dump(d,open(p,"w"),indent=2)' "$HOOKS_FILE"
bash "$INSTALL" --hooks >"$TMP/run3.log" 2>&1; check "reinstall after user edit exits 0" $?
[[ $(md5sum "$BAK" | cut -d' ' -f1) == "$BAK_SUM" ]]; check "backup not overwritten after intervening edit" $?
has_cmd "/tools/mine.sh"; check "intervening user edit preserved on reinstall" $?

# Dry-run writes nothing (seeded tree unchanged; fresh tree uncreated)
DRY_SUM=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
find "$CFG" "$SKILLS_DIR" | sort > "$TMP/before.list"
bash "$INSTALL" --dry-run --hooks >"$TMP/run4.log" 2>&1; check "--dry-run --hooks exits 0" $?
[[ $(md5sum "$HOOKS_FILE" | cut -d' ' -f1) == "$DRY_SUM" ]]; check "dry-run leaves hooks.json unchanged" $?
find "$CFG" "$SKILLS_DIR" | sort > "$TMP/after.list"; cmp -s "$TMP/before.list" "$TMP/after.list"; check "dry-run creates no files/dirs" $?
FRESH="$TMP/fresh-config"
AGY_CONFIG_DIR="$FRESH" AGY_SKILLS_DIR="$FRESH/skills" bash "$INSTALL" --dry-run --hooks >"$TMP/run4b.log" 2>&1; check "dry-run on fresh tree exits 0" $?
[[ ! -e "$FRESH" ]]; check "dry-run does not create a fresh config dir" $?

# Selective uninstall: managed gone, every foreign entry intact, skills kept
bash "$INSTALL" --uninstall-hooks >"$TMP/run5.log" 2>&1; check "--uninstall-hooks exits 0" $?
[[ $(managed_count braind-session-start.sh) == 0 && $(managed_count braind-stop-sweep.sh) == 0 && $(managed_count braind-bus-pointer.sh) == 0 ]]; check "uninstall removed every managed entry" $?
FOREIGN_KEPT=0; for n in user-audit.sh my-wrapper --extra /tools/keep.sh /tools/mine.sh eng-guard-pre-tool.sh eng-guard-session-hint.sh /opt/cad-mcp/guard.sh; do has_cmd "$n" && FOREIGN_KEPT=$((FOREIGN_KEPT+1)); done
[[ "$FOREIGN_KEPT" == 8 ]]; check "uninstall keeps all 8 foreign commands ($FOREIGN_KEPT)" $?
group_eq "$HOOKS_FILE" "cad-mcp" "$TMP/seed.json"; check "cad-mcp still value-equal after uninstall" $?
[[ -f "$SKILLS_DIR/learn/SKILL.md" ]]; check "--uninstall-hooks does no skill work" $?
[[ $(md5sum "$CFG/settings.json" | cut -d' ' -f1) == "$SET_SUM" ]]; check "settings.json still untouched after uninstall" $?

# Fresh install (no hooks.json): both managed entries land
rm -f "$HOOKS_FILE" "$BAK"
bash "$INSTALL" --hooks >"$TMP/run6.log" 2>&1; check "fresh --hooks install exits 0" $?
[[ $(managed_count braind-session-start.sh) == 1 && $(managed_count braind-stop-sweep.sh) == 1 && $(managed_count braind-bus-pointer.sh) == 1 ]]; check "fresh install lands SessionStart (S1 + bus pointer) + Stop" $?

# Malformed hooks.json: fail loudly, file unchanged
printf 'not json\n' > "$HOOKS_FILE"; BAD_SUM=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
bash "$INSTALL" --hooks >"$TMP/run7.log" 2>&1; [[ $? -ne 0 ]]; check "malformed hooks.json refused (nonzero)" $?
[[ $(md5sum "$HOOKS_FILE" | cut -d' ' -f1) == "$BAD_SUM" ]]; check "malformed hooks.json left unchanged" $?

# Literal ownership: near-miss identities under braind-* are FOREIGN
cat > "$HOOKS_FILE" <<'JSON'
{"braind-stop-sweep":{"Stop":[
 {"type":"command","command":"\"/workspace/clients/agy/hooks/scripts/braind-stop-sweepXsh\""},
 {"type":"command","command":"relative/clients/agy/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"\"/workspace//clients/agy/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_REPO/clients/agy/hooks/scripts/braind-stop-sweep.sh\""}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run8.log" 2>&1; check "literal-ownership install exits 0" $?
LIT=0; for n in "braind-stop-sweepXsh" "relative/clients" "/workspace//clients" 'BRAIND_REPO'; do has_cmd "$n" && LIT=$((LIT+1)); done
[[ "$LIT" == 4 ]]; check "all 4 near-miss lookalikes kept on install ($LIT)" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run9.log" 2>&1; check "literal-ownership uninstall exits 0" $?
LIT=0; for n in "braind-stop-sweepXsh" "relative/clients" "/workspace//clients" 'BRAIND_REPO'; do has_cmd "$n" && LIT=$((LIT+1)); done
[[ "$LIT" == 4 ]]; check "uninstall keeps all 4 near-miss foreign entries ($LIT)" $?

# Symlinked hooks.json: target updated, link preserved
REAL="$TMP/real-hooks.json"; printf '{"x-foreign-note":"linkme"}\n' > "$REAL"
rm -f "$HOOKS_FILE"; ln -s "$REAL" "$HOOKS_FILE"
bash "$INSTALL" --hooks >"$TMP/run10.log" 2>&1; check "symlinked hooks.json install exits 0" $?
[[ -L "$HOOKS_FILE" ]]; check "hooks.json symlink preserved (rename onto resolved target)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("x-foreign-note"))' "$REAL") == linkme ]]; check "symlink target keeps foreign keys" $?
HOOKS_FILE_SAVE="$HOOKS_FILE"; HOOKS_FILE="$REAL"
[[ $(managed_count braind-stop-sweep.sh) == 1 ]]; check "managed hooks landed in symlink target" $?
HOOKS_FILE="$HOOKS_FILE_SAVE"; rm -f "$HOOKS_FILE"

# Concurrent first installs: no corruption, no dupes, original backup
cat > "$HOOKS_FILE" <<'JSON'
{"eng-guard-pre-tool":{"PreToolUse":[{"type":"command","command":"/opt/cad-mcp/eng-guard-pre-tool.sh"}]}}
JSON
rm -f "$BAK"; CONC_SEED=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
PIDS=(); for i in 1 2 3 4; do bash "$INSTALL" --hooks >"$TMP/conc$i.log" 2>&1 & PIDS+=($!); done
CONC_OK=0; for p in "${PIDS[@]}"; do wait "$p" || CONC_OK=1; done
check "4 concurrent installs all exit 0" $CONC_OK
python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$HOOKS_FILE"; check "hooks.json valid after concurrent installs" $?
[[ $(managed_count braind-session-start.sh) == 1 && $(managed_count braind-stop-sweep.sh) == 1 && $(managed_count braind-bus-pointer.sh) == 1 ]]; check "exactly one managed entry each after concurrency" $?
[[ $(md5sum "$BAK" | cut -d' ' -f1) == "$CONC_SEED" ]]; check "concurrent first installs preserve ORIGINAL backup bytes" $?

# Shell-quoting: install from a checkout path with space, $ and quote;
# the installed commands must actually execute the scripts.
WEIRD="$TMP/we ird \$'q/checkout"
mkdir -p "$WEIRD/clients"
cp -r "$AGY_DIR" "$WEIRD/clients/agy"
WCFG="$TMP/weird-config"; mkdir -p "$WCFG"; printf '{}\n' > "$WCFG/hooks.json"
AGY_CONFIG_DIR="$WCFG" AGY_SKILLS_DIR="$WCFG/skills" bash "$WEIRD/clients/agy/install.sh" --hooks >"$TMP/run11.log" 2>&1
check "install from weird path exits 0 (see run11.log)" $?
CMD=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["braind-session-start"]["SessionStart"][0]["command"])' "$WCFG/hooks.json")
OUT=$(printf '%s' '{"hookEventName":"SessionStart","cwd":"/tmp","conversationId":"c1","transcriptPath":"/tmp/t","workspacePaths":["/tmp"]}' | bash -c "$CMD" 2>/dev/null)
[[ "$OUT" == *'injectSteps'* ]]; check "installed SessionStart executes from space/\$/quote path" $?
CMDSTOP=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["braind-stop-sweep"]["Stop"][0]["command"])' "$WCFG/hooks.json")
OUT=$(printf '%s' '{"hookEventName":"Stop","cwd":"/tmp"}' | BRAIND_HOME="$TMP/h" bash -c "$CMDSTOP" 2>/dev/null); ECW=$?
[[ $ECW -eq 0 && "$OUT" == *'"decision"'* ]]; check "installed Stop executes from space/\$/quote path (exit 0, decision)" $?
AGY_CONFIG_DIR="$WCFG" AGY_SKILLS_DIR="$WCFG/skills" bash "$WEIRD/clients/agy/install.sh" --uninstall-hooks >"$TMP/run12.log" 2>&1
check "weird-path uninstall exits 0" $?
HOOKS_FILE="$WCFG/hooks.json"
[[ $(managed_count braind-stop-sweep.sh) == 0 ]]; check "weird-path uninstall removed managed (quoted identity parsed)" $?
HOOKS_FILE="$CFG/hooks.json"

# Option errors: mutually exclusive / unknown, exit 2
bash "$INSTALL" --hooks --uninstall-hooks >"$TMP/run13.log" 2>&1; [[ $? -eq 2 ]]; check "--hooks + --uninstall-hooks refused (exit 2)" $?
bash "$INSTALL" --bogus >"$TMP/run14.log" 2>&1; [[ $? -eq 2 ]]; check "unknown option refused (exit 2)" $?

bash -n "$INSTALL" 2>/dev/null; check "bash -n install.sh" $?
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
