#!/usr/bin/env bash
# Installer contract tests for clients/agy/install.sh (items 30 & 53 §1):
# key+event-scoped managed identity (legacy braind-* one-token script OR
# Rust `<quoted braind> hook stop --harness agy` under braind-stop-sweep/Stop
# ONLY), original backup once, selective uninstall, atomic hooks.json write,
# shell-quoted checkout & BRAIND_BIN paths, cad-mcp foreign named groups
# value-equal, dry-run no-write, skills copied, mcp_config verified read-only,
# locked Stop-only ops (--replace-stop-hook rust|legacy=<cmd>,
# --remove-stop-hook, --reinsert-stop-hook FILE, --dry-run, --expect-sha256,
# convergent no-ops, R6-F8 slice digests), and the refusals: never
# settings.json / AGENTS.md / GEMINI.md. All behavioral tests use an explicit
# fixture via BRAIND_HOOKS_SNIPPET; the shipped-snippet check is separate at
# the bottom. All paths live in a temp AGY_CONFIG_DIR / AGY_SKILLS_DIR — zero
# live ~/.gemini writes.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
AGY_DIR="$(cd "$HERE/../.." && pwd)"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
CFG="$TMP/config"; SKILLS_DIR="$TMP/skills-dest"
mkdir -p "$CFG" "$TMP/bin"
export AGY_CONFIG_DIR="$CFG" AGY_SKILLS_DIR="$SKILLS_DIR"
HOOKS_FILE="$CFG/hooks.json"
INSTALL="$AGY_DIR/install.sh"

# Stub executable braind for all behavioral tests (zero daemon/model calls).
STUB_BRAIND="$TMP/bin/braind"
cat > "$STUB_BRAIND" <<'SH'
#!/usr/bin/env bash
if [[ "${1:-}" == "hook" && "${2:-}" == "stop" && "${3:-}" == "--harness" && "${4:-}" == "agy" ]]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi
exit 1
SH
chmod +x "$STUB_BRAIND"
export BRAIND_BIN="$STUB_BRAIND"

# Explicit snippet fixture via BRAIND_HOOKS_SNIPPET (independent of shipped hooks.json).
FIXTURE_SNIPPET="$TMP/fixture-hooks.json"
cat > "$FIXTURE_SNIPPET" <<'JSON'
{
  "braind-session-start": {
    "SessionStart": [
      {
        "type": "command",
        "command": "\"$BRAIND_REPO/clients/agy/hooks/scripts/braind-session-start.sh\"",
        "timeout": 10
      }
    ]
  },
  "braind-bus-pointer": {
    "SessionStart": [
      {
        "type": "command",
        "command": "\"$BRAIND_REPO/clients/agy/hooks/scripts/braind-bus-pointer.sh\"",
        "timeout": 10
      }
    ]
  },
  "braind-stop-sweep": {
    "Stop": [
      {
        "type": "command",
        "command": "\"$BRAIND_BIN\" hook stop --harness agy",
        "timeout": 10
      }
    ]
  }
}
JSON
export BRAIND_HOOKS_SNIPPET="$FIXTURE_SNIPPET"

sha256_file(){ sha256sum "$1" | cut -d' ' -f1; }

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
managed_legacy_count(){ # exact legacy managed entries for a script, braind-* keys only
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
            if len(toks)==1 and os.path.isabs(toks[0]) and not toks[0].startswith("//") \
               and os.path.normpath(toks[0])==toks[0] \
               and toks[0].split("/")[-5:-1]==["clients","agy","hooks","scripts"] \
               and toks[0].split("/")[-1]==want: n+=1
print(n)
PY
}
managed_rust_stop_count(){ # exact Rust managed Stop entries under braind-stop-sweep/Stop
  python3 - "$HOOKS_FILE" <<'PY'
import json,os,shlex,sys
doc=json.load(open(sys.argv[1])); n=0
grp=doc.get("braind-stop-sweep")
if isinstance(grp,dict) and isinstance(grp.get("Stop"),list):
    for h in grp["Stop"]:
        if not isinstance(h,dict): continue
        try: toks=shlex.split(h.get("command",""))
        except ValueError: toks=[]
        if len(toks)==5 and toks[1:]==["hook","stop","--harness","agy"] \
           and os.path.isabs(toks[0]) and not toks[0].startswith("//") \
           and os.path.normpath(toks[0])==toks[0] and os.path.basename(toks[0])=="braind":
            n+=1
print(n)
PY
}
# Independent jq -cS slice digest oracle (R6-F8) for braind-stop-sweep/Stop.
expected_slice_sha(){
  python3 - "$1" <<'PY' | jq -cS . | sha256sum | cut -d' ' -f1
import json,os,shlex,sys
MANAGED={"braind-session-start.sh","braind-stop-sweep.sh","braind-bus-pointer.sh"}
TAIL=["clients","agy","hooks","scripts"]
def has_exp(c):
    s=d=False; i=0
    while i<len(c):
        ch=c[i]
        if s:
            if ch=="'": s=False
        elif d:
            if ch=='"': d=False
            elif ch=="\\": i+=1
            elif ch in "$`": return True
        else:
            if ch=="'": s=True
            elif ch=='"': d=True
            elif ch=="\\": i+=1
            elif ch in "$`*?[&|;()<>{}" or ord(ch)<32: return True
        i+=1
    return False
def is_m(cmd):
    if not isinstance(cmd,str) or not cmd.strip() or has_exp(cmd): return False
    try: toks=shlex.split(cmd)
    except ValueError: return False
    if len(toks)==1:
        t=toks[0]
        if t.startswith("//") or not os.path.isabs(t) or os.path.normpath(t)!=t: return False
        p=t.split("/")
        return len(p)>=6 and p[-5:-1]==TAIL and p[-1] in MANAGED
    if len(toks)==5 and toks[1:]==["hook","stop","--harness","agy"]:
        t=toks[0]
        if t.startswith("//") or not os.path.isabs(t) or os.path.normpath(t)!=t: return False
        return os.path.basename(t)=="braind"
    return False
doc=json.load(open(sys.argv[1]))
entries=(doc.get("braind-stop-sweep") or {}).get("Stop") or []
sl=[[i,e] for i,e in enumerate(entries) if isinstance(e,dict) and is_m(e.get("command",""))]
print(json.dumps(sl))
PY
}
json_diff_paths(){ # json_diff_paths <file1> <file2> -> newline-separated changed paths
  python3 - "$1" "$2" <<'PY'
import json,sys
a=json.load(open(sys.argv[1])); b=json.load(open(sys.argv[2]))
out=[]
def walk(x,y,p):
    if type(x)!=type(y):
        out.append(p); return
    if isinstance(x,dict):
        for k in sorted(set(x)|set(y)):
            np=f"{p}.{k}" if p else k
            if k not in x or k not in y: out.append(np)
            else: walk(x[k],y[k],np)
    elif isinstance(x,list):
        if len(x)!=len(y): out.append(p); return
        for i,(xi,yi) in enumerate(zip(x,y)): walk(xi,yi,f"{p}[{i}]")
    elif x!=y:
        out.append(p)
walk(a,b,"")
print("\n".join(out))
PY
}

# =====================================================================
# SECTION 1: Baseline installer contract + upgrade-in-place (legacy -> Rust)
# =====================================================================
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
printf '{"sentinel":true}\n' > "$CFG/settings.json"
SET_SUM=$(md5sum "$CFG/settings.json" | cut -d' ' -f1)
printf '{"mcpServers":{"other":{}}}\n' > "$CFG/mcp_config.json"
MCP_SUM=$(md5sum "$CFG/mcp_config.json" | cut -d' ' -f1)
mkdir -p "$SKILLS_DIR/foreign-skill"; printf 'foreign\n' > "$SKILLS_DIR/foreign-skill/SKILL.md"

bash "$INSTALL" --hooks >"$TMP/run1.log" 2>&1; check "install --hooks exits 0 (see run1.log)" $?
has_cmd "user-audit.sh"; check "same-dir foreign script kept" $?
has_cmd "my-wrapper"; check "wrapper around shipped script kept" $?
has_cmd "--extra"; check "extra-args entry kept as foreign" $?
has_cmd "/tools/keep.sh"; check "unrelated hook kept" $?
has_cmd "/old/checkout/"; [[ $? -ne 0 ]]; check "stale legacy managed entries replaced (upgrade-in-place)" $?
[[ $(managed_legacy_count braind-session-start.sh) == 1 ]]; check "exactly one managed SessionStart installed" $?
[[ $(managed_legacy_count braind-stop-sweep.sh) == 0 && $(managed_rust_stop_count) == 1 ]]; check "legacy Stop upgraded in place to exactly one managed Rust Stop" $?
[[ $(managed_legacy_count braind-bus-pointer.sh) == 1 ]]; check "exactly one managed bus-pointer SessionStart installed" $?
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

# Selective uninstall: managed gone (incl. Rust Stop), every foreign intact
bash "$INSTALL" --uninstall-hooks >"$TMP/run5.log" 2>&1; check "--uninstall-hooks exits 0" $?
[[ $(managed_legacy_count braind-session-start.sh) == 0 && $(managed_legacy_count braind-stop-sweep.sh) == 0 && $(managed_rust_stop_count) == 0 && $(managed_legacy_count braind-bus-pointer.sh) == 0 ]]; check "uninstall removed every managed entry (incl. Rust Stop)" $?
FOREIGN_KEPT=0; for n in user-audit.sh my-wrapper --extra /tools/keep.sh /tools/mine.sh eng-guard-pre-tool.sh eng-guard-session-hint.sh /opt/cad-mcp/guard.sh; do has_cmd "$n" && FOREIGN_KEPT=$((FOREIGN_KEPT+1)); done
[[ "$FOREIGN_KEPT" == 8 ]]; check "uninstall keeps all 8 foreign commands ($FOREIGN_KEPT)" $?
group_eq "$HOOKS_FILE" "cad-mcp" "$TMP/seed.json"; check "cad-mcp still value-equal after uninstall" $?
[[ -f "$SKILLS_DIR/learn/SKILL.md" ]]; check "--uninstall-hooks does no skill work" $?
[[ $(md5sum "$CFG/settings.json" | cut -d' ' -f1) == "$SET_SUM" ]]; check "settings.json still untouched after uninstall" $?

# Fresh install (no hooks.json): all managed entries land
rm -f "$HOOKS_FILE" "$BAK"
bash "$INSTALL" --hooks >"$TMP/run6.log" 2>&1; check "fresh --hooks install exits 0" $?
[[ $(managed_legacy_count braind-session-start.sh) == 1 && $(managed_rust_stop_count) == 1 && $(managed_legacy_count braind-bus-pointer.sh) == 1 ]]; check "fresh install lands SessionStart (S1 + bus pointer) + Rust Stop" $?

# Malformed hooks.json: fail loudly, file unchanged
printf 'not json\n' > "$HOOKS_FILE"; BAD_SUM=$(md5sum "$HOOKS_FILE" | cut -d' ' -f1)
bash "$INSTALL" --hooks >"$TMP/run7.log" 2>&1; [[ $? -ne 0 ]]; check "malformed hooks.json refused (nonzero)" $?
[[ $(md5sum "$HOOKS_FILE" | cut -d' ' -f1) == "$BAD_SUM" ]]; check "malformed hooks.json left unchanged" $?

# Literal ownership: near-miss identities under braind-* (legacy & Rust) are FOREIGN
cat > "$HOOKS_FILE" <<'JSON'
{"braind-stop-sweep":{"Stop":[
 {"type":"command","command":"\"/workspace/clients/agy/hooks/scripts/braind-stop-sweepXsh\""},
 {"type":"command","command":"relative/clients/agy/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"\"/workspace//clients/agy/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_REPO/clients/agy/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_BIN\" hook stop --harness agy"},
 {"type":"command","command":"braind hook stop --harness agy"},
 {"type":"command","command":"//usr/bin/braind hook stop --harness agy"},
 {"type":"command","command":"/usr/bin/braind hook stop --harness muse"},
 {"type":"command","command":"/usr/bin/braind hook stop --harness agy --extra"},
 {"type":"command","command":"/usr/bin/true&&/usr/bin/braind hook stop --harness agy"}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run8.log" 2>&1; check "literal-ownership install exits 0" $?
LIT=0
for n in "braind-stop-sweepXsh" "relative/clients" "/workspace//clients" 'BRAIND_REPO' 'BRAIND_BIN' "braind hook stop --harness agy" "//usr/bin/braind" "--harness muse" "--extra" "true&&"; do
  has_cmd "$n" && LIT=$((LIT+1))
done
[[ "$LIT" == 10 ]]; check "all 10 near-miss lookalikes kept on install ($LIT)" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run9.log" 2>&1; check "literal-ownership uninstall exits 0" $?
LIT=0
for n in "braind-stop-sweepXsh" "relative/clients" "/workspace//clients" 'BRAIND_REPO' 'BRAIND_BIN' "braind hook stop --harness agy" "//usr/bin/braind" "--harness muse" "--extra" "true&&"; do
  has_cmd "$n" && LIT=$((LIT+1))
done
[[ "$LIT" == 10 ]]; check "uninstall keeps all 10 near-miss foreign entries ($LIT)" $?

# Symlinked hooks.json: target updated, link preserved
REAL="$TMP/real-hooks.json"; printf '{"x-foreign-note":"linkme"}\n' > "$REAL"
rm -f "$HOOKS_FILE"; ln -s "$REAL" "$HOOKS_FILE"
bash "$INSTALL" --hooks >"$TMP/run10.log" 2>&1; check "symlinked hooks.json install exits 0" $?
[[ -L "$HOOKS_FILE" ]]; check "hooks.json symlink preserved (rename onto resolved target)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("x-foreign-note"))' "$REAL") == linkme ]]; check "symlink target keeps foreign keys" $?
HOOKS_FILE_SAVE="$HOOKS_FILE"; HOOKS_FILE="$REAL"
[[ $(managed_rust_stop_count) == 1 ]]; check "managed Rust Stop landed in symlink target" $?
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
[[ $(managed_legacy_count braind-session-start.sh) == 1 && $(managed_rust_stop_count) == 1 && $(managed_legacy_count braind-bus-pointer.sh) == 1 ]]; check "exactly one managed entry each after concurrency" $?
[[ $(md5sum "$BAK" | cut -d' ' -f1) == "$CONC_SEED" ]]; check "concurrent first installs preserve ORIGINAL backup bytes" $?

# Shell-quoting: checkout AND BRAIND_BIN with space, $ and quote
WEIRD="$TMP/we ird \$'q/checkout"
mkdir -p "$WEIRD/clients" "$WEIRD/bin"
cp -r "$AGY_DIR" "$WEIRD/clients/agy"
cp "$STUB_BRAIND" "$WEIRD/bin/braind"; chmod +x "$WEIRD/bin/braind"
WCFG="$TMP/weird-config"; mkdir -p "$WCFG"; printf '{}\n' > "$WCFG/hooks.json"
AGY_CONFIG_DIR="$WCFG" AGY_SKILLS_DIR="$WCFG/skills" BRAIND_BIN="$WEIRD/bin/braind" bash "$WEIRD/clients/agy/install.sh" --hooks >"$TMP/run11.log" 2>&1
check "install from weird path exits 0 (see run11.log)" $?
CMD=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["braind-session-start"]["SessionStart"][0]["command"])' "$WCFG/hooks.json")
OUT=$(printf '%s' '{"hookEventName":"SessionStart","cwd":"/tmp","conversationId":"c1","transcriptPath":"/tmp/t","workspacePaths":["/tmp"]}' | bash -c "$CMD" 2>/dev/null)
[[ "$OUT" == *'injectSteps'* ]]; check "installed SessionStart executes from space/\$/quote path" $?
CMDSTOP=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["braind-stop-sweep"]["Stop"][0]["command"])' "$WCFG/hooks.json")
OUT=$(printf '%s' '{"hookEventName":"Stop","cwd":"/tmp"}' | BRAIND_HOME="$TMP/h" bash -c "$CMDSTOP" 2>/dev/null); ECW=$?
[[ $ECW -eq 0 && "$OUT" == *'"decision"'* ]]; check "installed Rust Stop executes from space/\$/quote BRAIND_BIN (exit 0, decision)" $?
AGY_CONFIG_DIR="$WCFG" AGY_SKILLS_DIR="$WCFG/skills" BRAIND_BIN="$WEIRD/bin/braind" bash "$WEIRD/clients/agy/install.sh" --uninstall-hooks >"$TMP/run12.log" 2>&1
check "weird-path uninstall exits 0" $?
HOOKS_FILE="$WCFG/hooks.json"
[[ $(managed_rust_stop_count) == 0 ]]; check "weird-path uninstall removed managed Rust Stop (quoted identity parsed)" $?
HOOKS_FILE="$CFG/hooks.json"

# =====================================================================
# SECTION 2: LIVE-SHAPE FIXTURE + F1 CROSS-EVENT (full installer & Stop ops)
# =====================================================================
# Create an existing executable legacy Stop script at a scratch path matching
# clients/agy/hooks/scripts/braind-stop-sweep.sh so legacy=<cmd> validates it.
LEG_REPO="$TMP/legacy-repo"
LEG_STOP="$LEG_REPO/clients/agy/hooks/scripts/braind-stop-sweep.sh"
mkdir -p "$(dirname "$LEG_STOP")"
printf '#!/usr/bin/env bash\nprintf '\''{"decision":"allow"}\\n'\''\n' > "$LEG_STOP"
chmod +x "$LEG_STOP"

make_live_shape(){ # writes live-shape hooks.json to $1
  python3 - "$1" "$LEG_STOP" "$LEG_REPO" <<'PY'
import json, sys
out_path, leg_stop, leg_repo = sys.argv[1:4]
doc = {
    "eng-guard-pre-tool": {
        "PreToolUse": [
            {
                "type": "command",
                "command": "/opt/cad-mcp/eng-guard-pre-tool.sh --strict",
                "matcher": "write_file|edit_file",
                "timeout": 5,
            }
        ]
    },
    "eng-guard-session-hint": {
        "SessionStart": [
            {
                "type": "command",
                "command": "/opt/cad-mcp/eng-guard-session-hint.sh",
                "timeout": 5,
            }
        ]
    },
    "braind-session-start": {
        "SessionStart": [
            {
                "type": "command",
                "command": f"{leg_repo}/clients/agy/hooks/scripts/braind-session-start.sh",
                "timeout": 10,
            }
        ]
    },
    "braind-bus-pointer": {
        "SessionStart": [
            {
                "type": "command",
                "command": f"{leg_repo}/clients/agy/hooks/scripts/braind-bus-pointer.sh",
                "timeout": 10,
            }
        ]
    },
    "braind-stop-sweep": {
        "Stop": [
            {
                "type": "command",
                "command": leg_stop,
                "timeout": 10,
            }
        ]
    },
}
with open(out_path, "w", encoding="utf-8") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
PY
}

# F1 cross-event: live-shape + user registrations of the identical Rust command
# under (i) my-stop/Stop and (ii) braind-stop-sweep/SessionStart.
F1_CFG="$TMP/f1-cfg"; mkdir -p "$F1_CFG"
F1_FILE="$F1_CFG/hooks.json"
make_live_shape "$F1_FILE"
RUST_CMD="$STUB_BRAIND hook stop --harness agy"
python3 - "$F1_FILE" "$RUST_CMD" <<'PY'
import json, sys
p, rust_cmd = sys.argv[1:3]
d = json.load(open(p))
d["my-stop"] = {"Stop": [{"type": "command", "command": rust_cmd, "timeout": 10}]}
d["braind-stop-sweep"]["SessionStart"] = [{"type": "command", "command": rust_cmd, "timeout": 10}]
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, indent=2); f.write("\n")
PY
cp "$F1_FILE" "$TMP/f1-seed.json"

AGY_CONFIG_DIR="$F1_CFG" AGY_SKILLS_DIR="$F1_CFG/skills" bash "$INSTALL" --hooks >"$TMP/f1-inst.log" 2>&1
check "F1 cross-event full --hooks exits 0" $?
group_eq "$F1_FILE" "my-stop" "$TMP/f1-seed.json"; check "F1: my-stop/Stop survives full --hooks value-equal" $?
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
sys.exit(0 if a["braind-stop-sweep"]["SessionStart"] == b["braind-stop-sweep"]["SessionStart"] else 1)
PY
check "F1: braind-stop-sweep/SessionStart survives full --hooks value-equal" $?

AGY_CONFIG_DIR="$F1_CFG" AGY_SKILLS_DIR="$F1_CFG/skills" bash "$INSTALL" --uninstall-hooks >"$TMP/f1-uninst.log" 2>&1
check "F1 cross-event full --uninstall-hooks exits 0" $?
group_eq "$F1_FILE" "my-stop" "$TMP/f1-seed.json"; check "F1: my-stop/Stop survives full --uninstall-hooks value-equal" $?
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
sys.exit(0 if a["braind-stop-sweep"]["SessionStart"] == b["braind-stop-sweep"]["SessionStart"] and "Stop" not in a["braind-stop-sweep"] else 1)
PY
check "F1: braind-stop-sweep/SessionStart survives full --uninstall-hooks value-equal while managed Stop removed" $?

# F1 cross-event with Stop-only ops: replace rust, replace legacy, remove, reinsert never touch them.
cp "$TMP/f1-seed.json" "$F1_FILE"
AGY_CONFIG_DIR="$F1_CFG" AGY_SKILLS_DIR="$TMP/no-skills-f1" bash "$INSTALL" --replace-stop-hook rust >"$TMP/f1-rep.json" 2>"$TMP/f1-rep.err"
check "F1: --replace-stop-hook rust exits 0" $?
[[ ! -e "$TMP/no-skills-f1" ]]; check "F1: Stop-only op does not copy skills" $?
group_eq "$F1_FILE" "my-stop" "$TMP/f1-seed.json"; check "F1: my-stop/Stop untouched by replace rust" $?
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
sys.exit(0 if a["braind-stop-sweep"]["SessionStart"] == b["braind-stop-sweep"]["SessionStart"] else 1)
PY
check "F1: braind-stop-sweep/SessionStart untouched by replace rust" $?

AGY_CONFIG_DIR="$F1_CFG" bash "$INSTALL" --remove-stop-hook >"$TMP/f1-rem.json" 2>"$TMP/f1-rem.err"
check "F1: --remove-stop-hook exits 0" $?
python3 - "$TMP/f1-rem.json" "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
rec = json.load(open(sys.argv[1]))
cur = json.load(open(sys.argv[2]))
seed = json.load(open(sys.argv[3]))
assert rec["event_dropped"] is True and rec["key_dropped"] is False, rec
assert cur["my-stop"] == seed["my-stop"]
assert cur["braind-stop-sweep"]["SessionStart"] == seed["braind-stop-sweep"]["SessionStart"]
assert "Stop" not in cur["braind-stop-sweep"]
PY
check "F1: --remove-stop-hook drops Stop only (key_dropped=false), preserves cross-event user entries" $?

AGY_CONFIG_DIR="$F1_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/f1-rem.json" >"$TMP/f1-rei.json" 2>"$TMP/f1-rei.err"
check "F1: --reinsert-stop-hook exits 0" $?
group_eq "$F1_FILE" "my-stop" "$TMP/f1-seed.json"; check "F1: my-stop/Stop untouched by reinsert" $?
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
sys.exit(0 if a["braind-stop-sweep"]["SessionStart"] == b["braind-stop-sweep"]["SessionStart"] else 1)
PY
check "F1: braind-stop-sweep/SessionStart untouched by reinsert" $?

# =====================================================================
# SECTION 3: LIVE-SHAPE REPLACE RUST / UNRELATED EDIT / INVERSE LEGACY
# =====================================================================
LS_CFG="$TMP/ls-cfg"; mkdir -p "$LS_CFG"
LS_REAL="$TMP/ls-real-hooks.json"
make_live_shape "$LS_REAL"
cp "$LS_REAL" "$TMP/ls-orig.json"
chmod 640 "$LS_REAL"
LS_FILE="$LS_CFG/hooks.json"
ln -s "$LS_REAL" "$LS_FILE"

ORIG_SHA=$(sha256_file "$LS_REAL")
ORIG_SLICE=$(expected_slice_sha "$LS_REAL")

# Preview + stale --expect-sha256 refusal + apply (R5-4 + R6-F8)
DRY_REP=$(AGY_CONFIG_DIR="$LS_CFG" AGY_SKILLS_DIR="$TMP/ls-noskills" bash "$INSTALL" --dry-run --replace-stop-hook rust 2>"$TMP/ls-dry1.err")
check "replace rust --dry-run exits 0" $?
[[ $(sha256_file "$LS_REAL") == "$ORIG_SHA" && ! -e "$LS_REAL.bak-braind-hooks" && ! -e "$TMP/ls-noskills" ]]; check "replace rust --dry-run writes nothing (no file/backup/skills)" $?

# Stale --expect-sha256 check for replace rust
python3 - "$LS_REAL" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["x-stale-rust"] = 1
with open(p, "w", encoding="utf-8") as f: json.dump(d, f, indent=2); f.write("\n")
PY
STALE_RUST_SHA=$(sha256_file "$LS_REAL")
AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook rust --expect-sha256 "$ORIG_SHA" >"$TMP/ls-stalerust.out" 2>"$TMP/ls-stalerust.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$STALE_RUST_SHA" ]]; check "R5-4: intervening edit makes --expect-sha256 refuse with sha256 unchanged (replace rust)" $?
cp "$TMP/ls-orig.json" "$LS_REAL" && chmod 640 "$LS_REAL"

APP_REP=$(AGY_CONFIG_DIR="$LS_CFG" AGY_SKILLS_DIR="$TMP/ls-noskills" bash "$INSTALL" --replace-stop-hook rust --expect-sha256 "$ORIG_SHA" 2>"$TMP/ls-app1.err")
check "replace rust apply with --expect-sha256 exits 0" $?
[[ -n "$DRY_REP" && "$DRY_REP" == "$APP_REP" ]]; check "R5-4: replace rust --dry-run record equals apply record byte-for-byte" $?
[[ -L "$LS_FILE" ]]; check "replace rust preserves symlink (write-through)" $?
[[ $(stat -c %a "$LS_REAL") == 640 ]]; check "replace rust preserves permissions" $?
[[ ! -e "$TMP/ls-noskills" ]]; check "replace rust does not copy skills" $?
[[ $(json_diff_paths "$TMP/ls-orig.json" "$LS_REAL") == "braind-stop-sweep.Stop[0].command" ]]; check "replace rust JSON diff = exactly one changed path (Stop command)" $?

AFTER_REP_SHA=$(sha256_file "$LS_REAL")
AFTER_REP_SLICE=$(expected_slice_sha "$LS_REAL")
python3 - "$APP_REP" "$LEG_STOP" "$RUST_CMD" "$ORIG_SHA" "$AFTER_REP_SHA" "$ORIG_SLICE" "$AFTER_REP_SLICE" "$LS_REAL" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
leg, rust, bsha, asha, bsl, asl, fpath = sys.argv[2:9]
assert rec["before_command"] == leg, rec
assert rec["after_command"] == rust, rec
assert rec["before_sha256"] == bsha, rec
assert rec["after_sha256"] == asha, rec
assert rec["slice_before_sha256"] == bsl, rec
assert rec["slice_after_sha256"] == asl, rec
assert rec["noop"] is False, rec
doc = json.load(open(fpath))
assert list(doc["braind-stop-sweep"]["Stop"][0].keys()) == ["type", "command", "timeout"]
assert doc["braind-stop-sweep"]["Stop"][0]["timeout"] == 10
PY
check "replace rust record fields, slice digests (jq -cS), field order & timeout verified" $?

# Rerun preview & apply -> convergent no-op
DRY_REP2=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --dry-run --replace-stop-hook rust)
APP_REP2=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook rust)
[[ -n "$DRY_REP2" && "$DRY_REP2" == "$APP_REP2" ]]; check "R5-4: rerun replace rust dry-run equals apply" $?
python3 - "$APP_REP2" "$AFTER_REP_SHA" "$AFTER_REP_SLICE" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
assert rec["noop"] is True and rec["before_sha256"] == sys.argv[2] and rec["after_sha256"] == sys.argv[2]
assert rec["slice_before_sha256"] == sys.argv[3] and rec["slice_after_sha256"] == sys.argv[3]
PY
check "replace rust rerun is convergent no-op with matching after_sha256 & slice digests" $?
[[ $(sha256_file "$LS_REAL") == "$AFTER_REP_SHA" ]]; check "replace rust rerun leaves file bytes unchanged" $?

# R6-F8: Unrelated edit outside braind-stop-sweep/Stop -> before_sha256 changes, slice digests unchanged!
DRY_LEG_PRE=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
python3 - "$LS_REAL" <<'PY'
import json, sys
p = sys.argv[1]
d = json.load(open(p))
d["eng-guard-pre-tool"]["PreToolUse"][0]["timeout"] = 99
d["x-user-added"] = {"SessionStart": [{"type": "command", "command": "/opt/custom.sh"}]}
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, indent=2); f.write("\n")
PY
cp "$LS_REAL" "$TMP/ls-edited.json"
EDITED_SHA=$(sha256_file "$LS_REAL")
# R5-4 stale preview refusal via --expect-sha256
AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" --expect-sha256 "$AFTER_REP_SHA" >"$TMP/stale-leg.out" 2>"$TMP/stale-leg.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$EDITED_SHA" ]]; check "R5-4: intervening edit makes --expect-sha256 refuse with sha256 unchanged (legacy=)" $?

DRY_LEG=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
python3 - "$DRY_LEG_PRE" "$DRY_LEG" <<'PY'
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["before_sha256"] != b["before_sha256"]
assert a["slice_before_sha256"] == b["slice_before_sha256"]
assert a["slice_after_sha256"] == b["slice_after_sha256"]
PY
check "R6-F8: unrelated edit changes before_sha256 while leaving both slice digests unchanged" $?

APP_LEG=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" --expect-sha256 "$EDITED_SHA")
check "replace legacy=<recorded before_command> exits 0" $?
[[ -n "$DRY_LEG" && "$DRY_LEG" == "$APP_LEG" ]]; check "R5-4: replace legacy= --dry-run equals apply byte-for-byte" $?
[[ $(json_diff_paths "$TMP/ls-edited.json" "$LS_REAL") == "braind-stop-sweep.Stop[0].command" ]]; check "replace legacy= reverts ONLY Stop command; unrelated edit survives" $?
python3 - "$LS_REAL" "$LEG_STOP" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
assert d["braind-stop-sweep"]["Stop"][0]["command"] == sys.argv[2]
assert d["eng-guard-pre-tool"]["PreToolUse"][0]["timeout"] == 99
assert "x-user-added" in d
PY
check "unrelated edit (eng-guard timeout + foreign key) survived replace legacy=" $?
AFTER_LEG_SHA=$(sha256_file "$LS_REAL")
DRY_LEG2=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
APP_LEG2=$(AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP")
[[ -n "$DRY_LEG2" && "$DRY_LEG2" == "$APP_LEG2" ]]; check "R5-4: rerun replace legacy= dry-run equals apply" $?
python3 - "$APP_LEG2" "$AFTER_LEG_SHA" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["after_sha256"] == sys.argv[2] and r["before_sha256"] == sys.argv[2]
PY
check "replace legacy= rerun is convergent no-op" $?

# legacy= refusals: non-managed command; non-existent file; non-executable file
AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=/bin/true" >"$TMP/badleg1.out" 2>"$TMP/badleg1.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$AFTER_LEG_SHA" ]]; check "legacy= with non-managed command refused, sha256 unchanged" $?
AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=/nonexistent/clients/agy/hooks/scripts/braind-stop-sweep.sh" >"$TMP/badleg2.out" 2>"$TMP/badleg2.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$AFTER_LEG_SHA" ]]; check "legacy= with nonexistent path refused, sha256 unchanged" $?
NOEXEC_STOP="$TMP/noexec/clients/agy/hooks/scripts/braind-stop-sweep.sh"
mkdir -p "$(dirname "$NOEXEC_STOP")"; printf '#!/bin/sh\n' > "$NOEXEC_STOP"; chmod 644 "$NOEXEC_STOP"
AGY_CONFIG_DIR="$LS_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$NOEXEC_STOP" >"$TMP/badleg3.out" 2>"$TMP/badleg3.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$AFTER_LEG_SHA" ]]; check "legacy= with non-executable path refused, sha256 unchanged" $?

# =====================================================================
# SECTION 4: REMOVE ROUND TRIP + UNRELATED EDIT + REINSERT + REFUSALS
# =====================================================================
RM_CFG="$TMP/rm-cfg"; mkdir -p "$RM_CFG"
RM_FILE="$RM_CFG/hooks.json"
make_live_shape "$RM_FILE"
cp "$RM_FILE" "$TMP/rm-orig.json"
RM_ORIG_SHA=$(sha256_file "$RM_FILE")
RM_ORIG_SLICE=$(expected_slice_sha "$RM_FILE")

# R5-4 remove preview + stale check + apply
DRY_RM=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --dry-run --remove-stop-hook)
check "remove --dry-run exits 0" $?
[[ $(sha256_file "$RM_FILE") == "$RM_ORIG_SHA" && ! -e "$RM_FILE.bak-braind-hooks" ]]; check "remove --dry-run writes nothing" $?

# Intervening edit -> --expect-sha256 refuses
python3 - "$RM_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["x-bump"] = 1
json.dump(d, open(p, "w"), indent=2); open(p, "a").write("\n")
PY
BUMP_SHA=$(sha256_file "$RM_FILE")
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --remove-stop-hook --expect-sha256 "$RM_ORIG_SHA" >"$TMP/rm-stale.out" 2>"$TMP/rm-stale.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$BUMP_SHA" ]]; check "R5-4: remove --expect-sha256 refuses after intervening edit, sha256 unchanged" $?

# Restore clean live-shape for round trip
cp "$TMP/rm-orig.json" "$RM_FILE"
APP_RM=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --remove-stop-hook --expect-sha256 "$RM_ORIG_SHA")
check "remove apply with --expect-sha256 exits 0" $?
[[ -n "$DRY_RM" && "$DRY_RM" == "$APP_RM" ]]; check "R5-4: remove --dry-run equals apply byte-for-byte" $?
printf '%s\n' "$APP_RM" > "$TMP/agy-removal-record.json"

AFTER_RM_SHA=$(sha256_file "$RM_FILE")
EMPTY_SLICE=$(printf '[]' | jq -cS . | sha256sum | cut -d' ' -f1)
python3 - "$APP_RM" "$LEG_STOP" "$RM_ORIG_SHA" "$AFTER_RM_SHA" "$RM_ORIG_SLICE" "$EMPTY_SLICE" "$RM_FILE" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
leg, bsha, asha, bsl, asl, fpath = sys.argv[2:8]
assert rec["removed_entry"] == {"type": "command", "command": leg, "timeout": 10}, rec
assert rec["key"] == "braind-stop-sweep" and rec["event"] == "Stop" and rec["index"] == 0, rec
assert rec["key_dropped"] is True and rec["event_dropped"] is True and rec["noop"] is False, rec
assert rec["before_sha256"] == bsha and rec["after_sha256"] == asha, rec
assert rec["slice_before_sha256"] == bsl and rec["slice_after_sha256"] == asl, rec
doc = json.load(open(fpath))
assert "braind-stop-sweep" not in doc
PY
check "remove record fields, empty slice digest, and key/event drop verified" $?

# Remove rerun -> convergent no-op
DRY_RM2=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --dry-run --remove-stop-hook)
APP_RM2=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --remove-stop-hook)
[[ -n "$DRY_RM2" && "$DRY_RM2" == "$APP_RM2" ]]; check "R5-4: rerun remove dry-run equals apply" $?
python3 - "$APP_RM2" "$AFTER_RM_SHA" "$EMPTY_SLICE" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["before_sha256"] == sys.argv[2] and r["after_sha256"] == sys.argv[2]
assert r["slice_before_sha256"] == sys.argv[3] and r["slice_after_sha256"] == sys.argv[3]
PY
check "remove rerun is convergent no-op" $?

# legacy= and rust on removed slot both refuse (zero matches), sha256 unchanged
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" >"$TMP/rm-leg.out" 2>"$TMP/rm-leg.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$AFTER_RM_SHA" ]]; check "legacy= on removed slot refuses (zero matches), sha256 unchanged" $?
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --replace-stop-hook rust >"$TMP/rm-rust.out" 2>"$TMP/rm-rust.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$AFTER_RM_SHA" ]]; check "replace rust on removed slot refuses (zero matches), sha256 unchanged" $?

# Unrelated edit before reinsert -> preview + stale check + apply + verify result == fixture + edit
DRY_REI_PRE=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --dry-run --reinsert-stop-hook "$TMP/agy-removal-record.json")
python3 - "$RM_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["eng-guard-pre-tool"]["PreToolUse"][0]["timeout"] = 77
d["x-after-remove"] = "kept"
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, indent=2); f.write("\n")
PY
RM_EDITED_SHA=$(sha256_file "$RM_FILE")
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/agy-removal-record.json" --expect-sha256 "$AFTER_RM_SHA" >"$TMP/rei-stale.out" 2>"$TMP/rei-stale.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$RM_EDITED_SHA" ]]; check "R5-4: reinsert --expect-sha256 refuses after intervening edit, sha256 unchanged" $?

DRY_REI=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --dry-run --reinsert-stop-hook "$TMP/agy-removal-record.json")
python3 - "$DRY_REI_PRE" "$DRY_REI" <<'PY'
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["before_sha256"] != b["before_sha256"]
assert a["slice_before_sha256"] == b["slice_before_sha256"]
assert a["slice_after_sha256"] == b["slice_after_sha256"]
PY
check "R6-F8: reinsert unrelated edit changes before_sha256, keeps both slice digests unchanged" $?

APP_REI=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/agy-removal-record.json" --expect-sha256 "$RM_EDITED_SHA")
check "reinsert apply with --expect-sha256 exits 0" $?
[[ -n "$DRY_REI" && "$DRY_REI" == "$APP_REI" ]]; check "R5-4: reinsert --dry-run equals apply byte-for-byte" $?
AFTER_REI_SHA=$(sha256_file "$RM_FILE")
python3 - "$RM_FILE" "$TMP/rm-orig.json" "$APP_REI" "$RM_EDITED_SHA" "$AFTER_REI_SHA" "$EMPTY_SLICE" "$RM_ORIG_SLICE" <<'PY'
import json, sys
cur = json.load(open(sys.argv[1]))
orig = json.load(open(sys.argv[2]))
rec = json.loads(sys.argv[3])
bsha, asha, bsl, asl = sys.argv[4:8]
expected = dict(orig)
expected["eng-guard-pre-tool"] = json.loads(json.dumps(orig["eng-guard-pre-tool"]))
expected["eng-guard-pre-tool"]["PreToolUse"][0]["timeout"] = 77
expected["x-after-remove"] = "kept"
assert cur == expected, f"mismatch:\n{cur}\nvs\n{expected}"
assert rec["inserted_at"] == 0 and rec["noop"] is False
assert rec["before_sha256"] == bsha and rec["after_sha256"] == asha
assert rec["slice_before_sha256"] == bsl and rec["slice_after_sha256"] == asl
PY
check "reinsert result == fixture + unrelated edit, entry back at index 0, slice digests verified" $?

# Reinsert AGAIN -> convergent no-op
DRY_REI2=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --dry-run --reinsert-stop-hook "$TMP/agy-removal-record.json")
APP_REI2=$(AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/agy-removal-record.json")
[[ -n "$DRY_REI2" && "$DRY_REI2" == "$APP_REI2" ]]; check "R5-4: rerun reinsert dry-run equals apply" $?
python3 - "$APP_REI2" "$AFTER_REI_SHA" "$RM_ORIG_SLICE" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["before_sha256"] == sys.argv[2] and r["after_sha256"] == sys.argv[2]
assert r["slice_before_sha256"] == sys.argv[3] and r["slice_after_sha256"] == sys.argv[3]
PY
check "reinsert rerun is convergent no-op, sha256 unchanged" $?

# Reinsert with a DIFFERENT managed Stop present refuses, sha256 unchanged
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --replace-stop-hook rust >"$TMP/rm-torust.json"
DIFF_SHA=$(sha256_file "$RM_FILE")
AGY_CONFIG_DIR="$RM_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/agy-removal-record.json" >"$TMP/rei-diff.out" 2>"$TMP/rei-diff.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$DIFF_SHA" ]]; check "reinsert with different managed Stop present refuses, sha256 unchanged" $?

# =====================================================================
# SECTION 5: DUPLICATE MANAGED STOP + FOREIGN ENTRY UNDER braind-stop-sweep/Stop
# =====================================================================
DUP_CFG="$TMP/dup-cfg"; mkdir -p "$DUP_CFG"
DUP_FILE="$DUP_CFG/hooks.json"
cat > "$DUP_FILE" <<JSON
{
  "braind-stop-sweep": {
    "Stop": [
      {"type": "command", "command": "/opt/user-stop-foreign.sh", "timeout": 5},
      {"type": "command", "command": "$LEG_STOP", "timeout": 10},
      {"type": "command", "command": "$RUST_CMD", "timeout": 10}
    ]
  }
}
JSON
DUP_SHA=$(sha256_file "$DUP_FILE")
AGY_CONFIG_DIR="$DUP_CFG" bash "$INSTALL" --replace-stop-hook rust >"$TMP/d1.out" 2>"$TMP/d1.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: replace rust refuses, sha256 unchanged" $?
AGY_CONFIG_DIR="$DUP_CFG" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" >"$TMP/d2.out" 2>"$TMP/d2.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: replace legacy= refuses, sha256 unchanged" $?
AGY_CONFIG_DIR="$DUP_CFG" bash "$INSTALL" --remove-stop-hook >"$TMP/d3.out" 2>"$TMP/d3.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: remove refuses, sha256 unchanged" $?
AGY_CONFIG_DIR="$DUP_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/agy-removal-record.json" >"$TMP/d4.out" 2>"$TMP/d4.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: reinsert refuses, sha256 unchanged" $?

# Single managed Stop alongside a foreign entry under braind-stop-sweep/Stop: foreign untouched
MIX_CFG="$TMP/mix-cfg"; mkdir -p "$MIX_CFG"
MIX_FILE="$MIX_CFG/hooks.json"
cat > "$MIX_FILE" <<JSON
{
  "braind-stop-sweep": {
    "Stop": [
      {"type": "command", "command": "/opt/user-stop-foreign.sh", "timeout": 5},
      {"type": "command", "command": "$LEG_STOP", "timeout": 10}
    ]
  }
}
JSON
AGY_CONFIG_DIR="$MIX_CFG" bash "$INSTALL" --remove-stop-hook >"$TMP/mix-rem.json"
check "single managed + foreign under braind-stop-sweep/Stop: remove exits 0" $?
python3 - "$TMP/mix-rem.json" "$MIX_FILE" <<'PY'
import json, sys
rec = json.load(open(sys.argv[1]))
doc = json.load(open(sys.argv[2]))
assert rec["index"] == 1 and rec["event_dropped"] is False and rec["key_dropped"] is False, rec
assert doc["braind-stop-sweep"]["Stop"] == [{"type": "command", "command": "/opt/user-stop-foreign.sh", "timeout": 5}]
PY
check "foreign entry under braind-stop-sweep/Stop untouched on remove (index=1, not dropped)" $?
AGY_CONFIG_DIR="$MIX_CFG" bash "$INSTALL" --reinsert-stop-hook "$TMP/mix-rem.json" >"$TMP/mix-rei.json"
python3 - "$TMP/mix-rei.json" "$MIX_FILE" "$LEG_STOP" <<'PY'
import json, sys
rec = json.load(open(sys.argv[1]))
doc = json.load(open(sys.argv[2]))
assert rec["inserted_at"] == 1
assert doc["braind-stop-sweep"]["Stop"][0]["command"] == "/opt/user-stop-foreign.sh"
assert doc["braind-stop-sweep"]["Stop"][1]["command"] == sys.argv[3]
PY
check "reinsert restores managed entry at index 1 alongside untouched foreign entry" $?

# =====================================================================
# SECTION 6: Option errors & BRAIND_BIN resolution refusals
# =====================================================================
bash "$INSTALL" --hooks --uninstall-hooks >"$TMP/opt1.log" 2>&1; [[ $? -eq 2 ]]; check "--hooks + --uninstall-hooks refused (exit 2)" $?
bash "$INSTALL" --hooks --replace-stop-hook rust >"$TMP/opt2.log" 2>&1; [[ $? -eq 2 ]]; check "--hooks + --replace-stop-hook refused (exit 2)" $?
bash "$INSTALL" --uninstall-hooks --remove-stop-hook >"$TMP/opt3.log" 2>&1; [[ $? -eq 2 ]]; check "--uninstall-hooks + --remove-stop-hook refused (exit 2)" $?
bash "$INSTALL" --replace-stop-hook rust --remove-stop-hook >"$TMP/opt4.log" 2>&1; [[ $? -eq 2 ]]; check "--replace-stop-hook + --remove-stop-hook refused (exit 2)" $?
bash "$INSTALL" --remove-stop-hook --reinsert-stop-hook "$TMP/agy-removal-record.json" >"$TMP/opt5.log" 2>&1; [[ $? -eq 2 ]]; check "--remove-stop-hook + --reinsert-stop-hook refused (exit 2)" $?
bash "$INSTALL" --hooks --expect-sha256 deadbeef >"$TMP/opt6.log" 2>&1; [[ $? -eq 2 ]]; check "--expect-sha256 with --hooks refused (exit 2)" $?
bash "$INSTALL" --replace-stop-hook bogus >"$TMP/opt7.log" 2>&1; [[ $? -eq 2 ]]; check "--replace-stop-hook bogus refused (exit 2)" $?
bash "$INSTALL" --bogus >"$TMP/opt8.log" 2>&1; [[ $? -eq 2 ]]; check "unknown option refused (exit 2)" $?

# BRAIND_BIN missing (empty env + PATH without braind) refuses
NOBIN_DIR="$TMP/nobin"; mkdir -p "$NOBIN_DIR"
for tool in bash python3 dirname basename mkdir cp rm chmod stat cut grep sed; do
  t=$(command -v "$tool" || true)
  [[ -n "$t" ]] && ln -sf "$t" "$NOBIN_DIR/$tool"
done
NOBIN_CFG="$TMP/nobin-cfg"; mkdir -p "$NOBIN_CFG"; make_live_shape "$NOBIN_CFG/hooks.json"
NOBIN_SHA=$(sha256_file "$NOBIN_CFG/hooks.json")
env -i HOME="$HOME" PATH="$NOBIN_DIR" AGY_CONFIG_DIR="$NOBIN_CFG" bash "$INSTALL" --replace-stop-hook rust >"$TMP/nobin.out" 2>"$TMP/nobin.err"
[[ $? -ne 0 && $(sha256_file "$NOBIN_CFG/hooks.json") == "$NOBIN_SHA" ]]; check "missing BRAIND_BIN and no braind on PATH refused, file unchanged" $?

# =====================================================================
# SECTION 7: SHIPPED-SNIPPET CHECK (separate; item 61 REMOVE flips this)
# =====================================================================
python3 - "$AGY_DIR/hooks/hooks.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
stop = doc["braind-stop-sweep"]["Stop"]
assert len(stop) == 1, stop
assert stop[0]["type"] == "command", stop
assert stop[0]["command"] == '"$BRAIND_BIN" hook stop --harness agy', stop
assert stop[0]["timeout"] == 10, stop
PY
check "shipped hooks/hooks.json carries Rust Stop command with timeout 10" $?

SHIP_CFG="$TMP/ship-cfg"; mkdir -p "$SHIP_CFG"
env -u BRAIND_HOOKS_SNIPPET AGY_CONFIG_DIR="$SHIP_CFG" AGY_SKILLS_DIR="$SHIP_CFG/skills" BRAIND_BIN="$STUB_BRAIND" bash "$INSTALL" --hooks >"$TMP/ship.log" 2>&1
check "default install --hooks (shipped snippet) exits 0" $?
HOOKS_FILE="$SHIP_CFG/hooks.json"
[[ $(managed_rust_stop_count) == 1 ]]; check "shipped snippet install lands Rust Stop command" $?
HOOKS_FILE="$CFG/hooks.json"

bash -n "$INSTALL" 2>/dev/null; check "bash -n install.sh" $?
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
