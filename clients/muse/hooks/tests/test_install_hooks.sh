#!/usr/bin/env bash
# Installer contract tests for clients/muse/install.sh (74cd H4+M & item 54 §1):
# event-scoped managed identity (legacy one-token script OR Rust
# `<quoted braind> hook stop --harness muse` under Stop ONLY), original backup
# preserved, selective uninstall, atomic settings write under both flocks,
# shell-quoted checkout & BRAIND_BIN paths, rustfmt behind separate opt-in,
# locked Stop-only ops (--replace-stop-hook rust|legacy=<cmd>,
# --remove-stop-hook with F2 user-field preservation & R5-5 digest-only record,
# --reinsert-stop-hook FILE digest-bound, --dry-run, --expect-sha256,
# convergent no-ops, R6-F8 slice digests). All behavioral tests use an explicit
# fixture via BRAIND_HOOKS_SNIPPET; the shipped-snippet check is separate at
# the bottom. Settings live in temp files via MUSE_SETTINGS — zero live writes.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
MUSE_DIR="$(cd "$HERE/../.." && pwd)"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin"
printf '#!/bin/bash\nexit 0\n' > "$TMP/bin/muse"; chmod +x "$TMP/bin/muse"
STUB_BRAIND="$TMP/bin/braind"
cat > "$STUB_BRAIND" <<'SH'
#!/usr/bin/env bash
if [[ "${1:-}" == "hook" && "${2:-}" == "stop" && "${3:-}" == "--harness" && "${4:-}" == "muse" ]]; then
  exit 0
fi
exit 1
SH
chmod +x "$STUB_BRAIND"
export PATH="$TMP/bin:$PATH"
export BRAIND_BIN="$STUB_BRAIND"

# Explicit snippet fixture via BRAIND_HOOKS_SNIPPET (independent of shipped hooks.json).
FIXTURE_SNIPPET="$TMP/fixture-hooks.json"
cat > "$FIXTURE_SNIPPET" <<'JSON'
{
  "description": "test fixture snippet",
  "hooks": {
    "SessionStart": [
      {"hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-session-start.sh\""}]}
    ],
    "Stop": [
      {"hooks": [{"type": "command", "command": "\"$BRAIND_BIN\" hook stop --harness muse"}]}
    ],
    "PreCompact": [
      {"hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-compact-observe.sh\""}]}
    ],
    "PostCompact": [
      {"hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-compact-observe.sh\""}]}
    ],
    "PostToolUse": [
      {"matcher": "write_file|edit_file", "hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/rustfmt-on-write.sh\""}]},
      {"matcher": "subagent_spawn", "hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-dispatch-return.sh\""}]}
    ],
    "PreToolUse": [
      {"matcher": "subagent_spawn", "hooks": [{"type": "command", "command": "\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-dispatch-guard.sh\""}]}
    ]
  }
}
JSON
export BRAIND_HOOKS_SNIPPET="$FIXTURE_SNIPPET"

SETTINGS="$TMP/settings.json"
export MUSE_SETTINGS="$SETTINGS"
INSTALL="$MUSE_DIR/install.sh"
sha256_file(){ sha256sum "$1" | cut -d' ' -f1; }
jget(){ python3 -c "$1" "$SETTINGS"; }
has_cmd(){ python3 - "$SETTINGS" "$1" <<'PY'
import json,sys
s=json.load(open(sys.argv[1])); needle=sys.argv[2]
found=[h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])]
print("yes" if any(needle in c for c in found) else "no")
PY
}
managed_rust_stop_count(){ python3 - "$1" <<'PY'
import json,os,shlex,sys
s=json.load(open(sys.argv[1])); n=0
for g in (s.get("hooks") or {}).get("Stop",[]):
    if not isinstance(g,dict): continue
    for h in g.get("hooks",[]):
        if not isinstance(h,dict): continue
        try: toks=shlex.split(h.get("command",""))
        except ValueError: toks=[]
        if len(toks)==5 and toks[1:]==["hook","stop","--harness","muse"] \
           and os.path.isabs(toks[0]) and not toks[0].startswith("//") \
           and os.path.normpath(toks[0])==toks[0] and os.path.basename(toks[0])=="braind":
            n+=1
print(n)
PY
}
# Independent jq -cS slice digest oracle (R6-F8) for event Stop: [gi, hi, hook].
expected_slice_sha(){
  python3 - "$1" <<'PY' | jq -cS . | sha256sum | cut -d' ' -f1
import json,os,shlex,sys
MANAGED={"braind-session-start.sh","braind-stop-sweep.sh","braind-compact-observe.sh","braind-dispatch-guard.sh","braind-dispatch-return.sh","rustfmt-on-write.sh"}
TAIL=["clients","muse","hooks","scripts"]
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
    if len(toks)==5 and toks[1:]==["hook","stop","--harness","muse"]:
        t=toks[0]
        if t.startswith("//") or not os.path.isabs(t) or os.path.normpath(t)!=t: return False
        return os.path.basename(t)=="braind"
    return False
s=json.load(open(sys.argv[1]))
sl=[]
for gi,g in enumerate((s.get("hooks") or {}).get("Stop",[]) or []):
    if not isinstance(g,dict): continue
    for hi,h in enumerate(g.get("hooks",[]) or []):
        if isinstance(h,dict) and is_m(h.get("command","")):
            sl.append([gi,hi,h])
print(json.dumps(sl))
PY
}
json_diff_paths(){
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
# SECTION 1: Baseline contract tests + upgrade-in-place (legacy -> Rust)
# =====================================================================
cat > "$SETTINGS" <<JSON
{"model":"keepme","hooks":{"Stop":[{"hooks":[
 {"type":"command","command":"\"/old/checkout/clients/muse/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"/workspace/clients/muse/hooks/scripts/user-audit.sh\""},
 {"type":"command","command":"my-wrapper /workspace/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"/tools/keep.sh"}
]}]}}
JSON
chmod 640 "$SETTINGS"

bash "$INSTALL" --hooks >"$TMP/run1.log" 2>&1; check "install --hooks exits 0" $?
[[ $(has_cmd "user-audit.sh") == yes ]]; check "mixed group: same-dir user script kept (H4)" $?
[[ $(has_cmd "my-wrapper") == yes ]]; check "mixed group: user wrapper around shipped script kept (H4)" $?
[[ $(has_cmd "/tools/keep.sh") == yes ]]; check "mixed group: unrelated hook kept (H4)" $?
[[ $(has_cmd "/old/checkout/") == no ]]; check "stale exact managed entry replaced (upgrade-in-place)" $?
[[ $(managed_rust_stop_count "$SETTINGS") == 1 ]]; check "managed Rust Stop installed (upgraded from legacy)" $?
[[ $(has_cmd "braind-session-start.sh") == yes ]]; check "managed SessionStart installed" $?
[[ $(has_cmd "rustfmt-on-write.sh") == no ]]; check "rustfmt NOT installed by --hooks alone (M opt-in split)" $?
[[ $(jget 'import json,sys; print(json.load(open(sys.argv[1])).get("model"))') == keepme ]]; check "foreign settings keys preserved" $?
[[ $(stat -c %a "$SETTINGS") == 640 ]]; check "settings permissions preserved (atomic write) (M)" $?
python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$SETTINGS"; check "settings valid JSON after install" $?
BAK="$SETTINGS.bak-braind-hooks"
[[ -f "$BAK" && $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("model"))' "$BAK") == keepme ]]; check "original backup created (M)" $?
BAK_SUM=$(md5sum "$BAK" | cut -d' ' -f1)

# Idempotency + backup preservation across reinstall with intervening edit
SUM1=$(md5sum "$SETTINGS" | cut -d' ' -f1)
bash "$INSTALL" --hooks >"$TMP/run2.log" 2>&1; check "reinstall exits 0" $?
SUM2=$(md5sum "$SETTINGS" | cut -d' ' -f1)
[[ "$SUM1" == "$SUM2" ]]; check "reinstall byte-identical (idempotent)" $?
COUNT_STOP=$(managed_rust_stop_count "$SETTINGS")
[[ "$COUNT_STOP" == 1 ]]; check "exactly one managed Rust Stop after reinstall ($COUNT_STOP)" $?
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["user_edit"]=42; json.dump(s,open(p,"w"),indent=2)' "$SETTINGS"
bash "$INSTALL" --hooks >"$TMP/run3.log" 2>&1; check "reinstall after user edit exits 0" $?
[[ $(md5sum "$BAK" | cut -d' ' -f1) == "$BAK_SUM" ]]; check "original backup unchanged across reinstalls (M)" $?
[[ $(jget 'import json,sys; print(json.load(open(sys.argv[1])).get("user_edit"))') == 42 ]]; check "intervening user edit preserved on reinstall" $?

# rustfmt opt-in, then default reinstall removes it again (managed strip)
bash "$INSTALL" --hooks --rustfmt-hook >"$TMP/run4.log" 2>&1; check "--rustfmt-hook install exits 0" $?
[[ $(has_cmd "rustfmt-on-write.sh") == yes ]]; check "rustfmt installed with --rustfmt-hook (M opt-in)" $?
bash "$INSTALL" --hooks >"$TMP/run5.log" 2>&1
[[ $(has_cmd "rustfmt-on-write.sh") == no ]]; check "default --hooks reinstall removes managed rustfmt (M)" $?

# Selective uninstall: managed gone (incl. Rust Stop), foreign + user edits intact
bash "$INSTALL" --uninstall-hooks >"$TMP/run6.log" 2>&1; check "--uninstall-hooks exits 0" $?
EXACT_LEFT=$(python3 - "$SETTINGS" <<'PY'
import json,os,shlex,sys
s=json.load(open(sys.argv[1]))
managed={"braind-session-start.sh","braind-stop-sweep.sh","braind-compact-observe.sh","braind-dispatch-guard.sh","braind-dispatch-return.sh","rustfmt-on-write.sh"}
left=0
for ev,gs in (s.get("hooks") or {}).items():
    for g in gs:
        for h in g.get("hooks",[]):
            try: toks=shlex.split(h.get("command",""))
            except ValueError: toks=[]
            if len(toks)==1 and os.path.basename(toks[0]) in managed: left+=1
            if ev=="Stop" and len(toks)==5 and toks[1:]==["hook","stop","--harness","muse"] and os.path.basename(toks[0])=="braind": left+=1
print(left)
PY
)
[[ "$EXACT_LEFT" == 0 ]]; check "uninstall removed every managed entry incl. Rust Stop ($EXACT_LEFT left) (M)" $?
FOREIGN_KEPT=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); cs=[h["command"] for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])]; print(sum(1 for c in cs if "user-audit" in c or "keep.sh" in c or "my-wrapper" in c))' "$SETTINGS")
[[ "$FOREIGN_KEPT" == 3 ]]; check "uninstall keeps all 3 foreign entries ($FOREIGN_KEPT) (M)" $?
[[ $(jget 'import json,sys; print(json.load(open(sys.argv[1])).get("user_edit"))') == 42 ]]; check "uninstall preserves user settings edits (M)" $?

# Shell-quoting: checkout AND BRAIND_BIN with space, $ and quote
WEIRD="$TMP/we ird \$'q/checkout"
mkdir -p "$WEIRD/clients" "$WEIRD/bin"
cp -r "$MUSE_DIR" "$WEIRD/clients/muse"
cp "$STUB_BRAIND" "$WEIRD/bin/braind"; chmod +x "$WEIRD/bin/braind"
SETTINGS2="$TMP/settings2.json"; printf '{}\n' > "$SETTINGS2"
MUSE_SETTINGS="$SETTINGS2" BRAIND_BIN="$WEIRD/bin/braind" bash "$WEIRD/clients/muse/install.sh" --hooks >"$TMP/run7.log" 2>&1
check "install from weird path exits 0 (see run7.log)" $?
CMD=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print([h["command"] for g in s["hooks"]["SessionStart"] for h in g["hooks"]][0])' "$SETTINGS2")
OUT=$(printf '%s' '{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}' | BRAIND_HOME="$TMP/h" bash -c "$CMD" 2>/dev/null)
[[ "$OUT" == *'SessionStart'* ]]; check "installed command executes from space/\$/quote path (M shell-quoting)" $?

# Literal ownership: near-miss identities (legacy + Rust) are FOREIGN and kept
SETTINGS_SAVE="$SETTINGS"
SETTINGS="$TMP/settings-literal.json"; export MUSE_SETTINGS="$SETTINGS"
cat > "$SETTINGS" <<'JSON'
{"hooks":{"Stop":[{"hooks":[
 {"type":"command","command":"\"/workspace/clients/muse/hooks/scripts/braind-stop-sweepXsh\""},
 {"type":"command","command":"relative/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"\"/workspace//clients/muse/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_BIN\" hook stop --harness muse"},
 {"type":"command","command":"braind hook stop --harness muse"},
 {"type":"command","command":"//usr/bin/braind hook stop --harness muse"},
 {"type":"command","command":"/usr/bin/braind hook stop --harness agy"},
 {"type":"command","command":"/usr/bin/braind hook stop --harness muse --extra"}
]}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run8.log" 2>&1; check "literal-ownership install exits 0" $?
[[ $(has_cmd "braind-stop-sweepXsh") == yes ]]; check "near-miss name (dot wildcard) kept as foreign" $?
[[ $(has_cmd "relative/clients") == yes ]]; check "relative-path lookalike kept as foreign" $?
[[ $(has_cmd "/workspace//clients") == yes ]]; check "double-slash lookalike kept as foreign" $?
[[ $(has_cmd 'BRAIND_REPO') == yes ]]; check "unresolved \$BRAIND_REPO snippet kept as foreign" $?
[[ $(has_cmd 'BRAIND_BIN') == yes && $(has_cmd '//usr/bin/braind') == yes && $(has_cmd '--harness agy') == yes && $(has_cmd '--extra') == yes ]]; check "Rust near-miss lookalikes kept as foreign on install" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run9.log" 2>&1; check "literal-ownership uninstall exits 0" $?
[[ $(has_cmd "braind-stop-sweepXsh") == yes && $(has_cmd "relative/clients") == yes && $(has_cmd "/workspace//clients") == yes && $(has_cmd 'BRAIND_REPO') == yes && $(has_cmd 'BRAIND_BIN') == yes && $(has_cmd '//usr/bin/braind') == yes && $(has_cmd '--harness agy') == yes && $(has_cmd '--extra') == yes ]]; check "uninstall keeps all near-miss foreign entries (legacy + Rust)" $?
SETTINGS="$SETTINGS_SAVE"; export MUSE_SETTINGS="$SETTINGS"

# Symlinked settings (atomic write): target updated, link preserved
REAL="$TMP/real-settings.json"; printf '{"model":"linkme"}\n' > "$REAL"
LINK="$TMP/link-settings.json"; ln -s "$REAL" "$LINK"
MUSE_SETTINGS="$LINK" bash "$INSTALL" --hooks >"$TMP/run10.log" 2>&1; check "symlinked-settings install exits 0" $?
[[ -L "$LINK" ]]; check "settings symlink preserved after install (atomic write)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("model"))' "$REAL") == linkme ]]; check "symlink target keeps foreign keys" $?
[[ $(managed_rust_stop_count "$REAL") == 1 ]]; check "managed Rust Stop landed in symlink target" $?

# Concurrent settings safety
SETTINGS4="$TMP/settings-conc.json"
printf '{"model":"conc","hooks":{"Stop":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}}\n' > "$SETTINGS4"
SEED_SUM=$(md5sum "$SETTINGS4" | cut -d' ' -f1)
PIDS=()
for i in 1 2 3 4; do
  MUSE_SETTINGS="$SETTINGS4" bash "$INSTALL" --hooks >"$TMP/conc$i.log" 2>&1 &
  PIDS+=($!)
done
CONC_OK=0; for p in "${PIDS[@]}"; do wait "$p" || CONC_OK=1; done
check "4 concurrent installs all exit 0" $CONC_OK
python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$SETTINGS4"; check "settings valid JSON after concurrent installs" $?
CONC_STOP=$(managed_rust_stop_count "$SETTINGS4")
[[ "$CONC_STOP" == 1 ]]; check "exactly one managed Rust Stop after concurrent installs ($CONC_STOP)" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("/tools/keep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS4") == yes ]]; check "foreign hook kept across concurrent installs" $?
[[ -f "$SETTINGS4.bak-braind-hooks" && $(md5sum "$SETTINGS4.bak-braind-hooks" | cut -d' ' -f1) == "$SEED_SUM" ]]; check "concurrent first installs preserve ORIGINAL backup bytes" $?

# Weird-path Stop hook executes; weird-path uninstall strips managed Rust Stop
CMDSTOP=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print([h["command"] for g in s["hooks"]["Stop"] for h in g["hooks"]][0])' "$SETTINGS2")
OUT=$(printf '%s' '{"hook_event_name":"Stop","stop_hook_active":false,"cwd":"/tmp","session_id":"s1","transcript_path":null}' | BRAIND_HOME="$TMP/h" bash -c "$CMDSTOP" 2>/dev/null); ECW=$?
[[ $ECW -eq 0 ]]; check "installed Rust Stop command executes from space/\$/quote BRAIND_BIN (exit 0)" $?
MUSE_SETTINGS="$SETTINGS2" BRAIND_BIN="$WEIRD/bin/braind" bash "$WEIRD/clients/muse/install.sh" --uninstall-hooks >"$TMP/run11.log" 2>&1; check "weird-path uninstall exits 0" $?
[[ $(managed_rust_stop_count "$SETTINGS2") == 0 ]]; check "weird-path uninstall removed managed Rust Stop (quoted identity parsed)" $?

# Muse settings-writer coordination (74cd turn 3)
SETTINGS5="$TMP/settings-muse-lock.json"
printf '{"model":"locky"}\n' > "$SETTINGS5"
python3 - "$SETTINGS5" "$TMP" <<'PY' &
import fcntl, json, os, sys, time
settings, tmp = sys.argv[1:3]
lock = os.path.join(os.path.dirname(settings), "." + os.path.basename(settings) + ".lock")
fd = os.open(lock, os.O_CREAT | os.O_RDWR, 0o644)
fcntl.flock(fd, fcntl.LOCK_EX)
open(os.path.join(tmp, "muse-lock.held"), "w").close()
time.sleep(2)
d = json.load(open(settings)); d["muse_edit"] = "survives"
with open(settings, "w") as f: json.dump(d, f, indent=2)
open(os.path.join(tmp, "muse-lock.edited"), "w").close()
fcntl.flock(fd, fcntl.LOCK_UN); os.close(fd)
PY
WRITER_PID=$!
for _ in $(seq 1 50); do [[ -f "$TMP/muse-lock.held" ]] && break; sleep 0.1; done
MUSE_SETTINGS="$SETTINGS5" bash "$INSTALL" --hooks >"$TMP/run12.log" 2>&1 &
INST_PID=$!
sleep 1
[[ ! -f "$TMP/muse-lock.edited" ]]; PRE_EDIT=$?
if kill -0 "$INST_PID" 2>/dev/null; then WAITED=0; else WAITED=1; fi
wait "$INST_PID"; INST_EC=$?
wait "$WRITER_PID" 2>/dev/null
check "installer exits 0 after muse-lock interleave" $INST_EC
check "installer still waiting while muse lock held (shared lock)" $WAITED
check "simulated muse edit happened under its lock" $PRE_EDIT
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("muse_edit"))' "$SETTINGS5") == survives ]]; check "edit made under muse lock survives install (shared lock)" $?
[[ $(managed_rust_stop_count "$SETTINGS5") == 1 ]]; check "hooks installed alongside interleaved muse edit" $?

# Uncooperative writer between read and rename (74cd turn 3)
SETTINGS6="$TMP/settings-race.json"
python3 -c 'import json,sys; json.dump({"model":"racy","pad":"x"*3000000}, open(sys.argv[1],"w"))' "$SETTINGS6"
python3 -c 'import json,sys; json.dump({"model":"racy","pad":"x"*3000000,"race_edit":"survives"}, open(sys.argv[1],"w"))' "$TMP/race-content.json"
python3 - "$SETTINGS6" "$TMP" <<'PY' &
import glob, os, shutil, sys, time
settings, tmp = sys.argv[1:3]
prepared = os.path.join(tmp, "race-content.json")
deadline = time.time() + 30
while time.time() < deadline:
    if glob.glob(os.path.join(tmp, ".settings.braind-*")):
        break
    time.sleep(0.001)
else:
    sys.exit(3)
shutil.copyfile(prepared, settings + ".race-tmp")
os.replace(settings + ".race-tmp", settings)
open(os.path.join(tmp, "race.fired"), "w").close()
PY
RACE_PID=$!
MUSE_SETTINGS="$SETTINGS6" bash "$INSTALL" --hooks >"$TMP/run13.log" 2>&1
check "installer exits 0 despite uncooperative mid-transaction writer (retry)" $?
wait "$RACE_PID"; RACE_EC=$?
check "racing writer provably fired mid-transaction (not vacuous)" $RACE_EC
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("race_edit"))' "$SETTINGS6") == survives ]]; check "uncooperative mid-transaction edit survives (recheck+retry)" $?
[[ $(managed_rust_stop_count "$SETTINGS6") == 1 ]]; check "hooks installed alongside racing edit" $?

# Merge retry preserves permission tightening (74cd turn 4)
SETTINGS7="$TMP/settings-mode-race.json"
python3 -c 'import json,os,sys; json.dump({"model":"modey","pad":"x"*3000000}, open(sys.argv[1],"w")); os.chmod(sys.argv[1],0o644)' "$SETTINGS7"
python3 -c 'import json,sys; json.dump({"model":"modey","pad":"x"*3000000,"mode_edit":"survives"}, open(sys.argv[1],"w"))' "$TMP/mode-content.json"
python3 - "$SETTINGS7" "$TMP" <<'PY' &
import glob, os, shutil, sys, time
settings, tmp = sys.argv[1:3]
prepared = os.path.join(tmp, "mode-content.json")
deadline = time.time() + 30
while time.time() < deadline:
    if glob.glob(os.path.join(tmp, ".settings.braind-*")):
        break
    time.sleep(0.001)
else:
    sys.exit(3)
shutil.copyfile(prepared, settings + ".race-tmp")
os.chmod(settings + ".race-tmp", 0o600)
os.replace(settings + ".race-tmp", settings)
open(os.path.join(tmp, "mode-race.fired"), "w").close()
PY
MRACE_PID=$!
MUSE_SETTINGS="$SETTINGS7" bash "$INSTALL" --hooks >"$TMP/run14.log" 2>&1
check "installer exits 0 despite mode-tightening race (retry)" $?
wait "$MRACE_PID"; check "mode-racing writer provably fired mid-transaction (not vacuous)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("mode_edit"))' "$SETTINGS7") == survives ]]; check "mode-race key edit survives (recheck+retry)" $?
[[ $(stat -c %a "$SETTINGS7") == 600 ]]; check "retry preserves tightened 0600 (bytes+metadata together)" $?

# Chmod-only race (74cd turn 5 #2)
SETTINGS7B="$TMP/settings-chmod-race.json"
python3 -c 'import json,os,sys; json.dump({"model":"chmoddy","pad":"x"*3000000}, open(sys.argv[1],"w")); os.chmod(sys.argv[1],0o644)' "$SETTINGS7B"
python3 - "$SETTINGS7B" "$TMP" <<'PY' &
import glob, os, sys, time
settings, tmp = sys.argv[1:3]
deadline = time.time() + 30
while time.time() < deadline:
    if glob.glob(os.path.join(tmp, ".settings.braind-*")):
        break
    time.sleep(0.001)
else:
    sys.exit(3)
os.chmod(settings, 0o600)
open(os.path.join(tmp, "chmod-race.fired"), "w").close()
PY
CRACE_PID=$!
MUSE_SETTINGS="$SETTINGS7B" bash "$INSTALL" --hooks >"$TMP/run14b.log" 2>&1
check "installer exits 0 despite chmod-only race (retry)" $?
wait "$CRACE_PID"; check "chmod-only writer provably fired mid-transaction (not vacuous)" $?
[[ $(stat -c %a "$SETTINGS7B") == 600 ]]; check "chmod-only 0644->0600 tightening preserved ((bytes,mode) snapshot retry)" $?
[[ $(managed_rust_stop_count "$SETTINGS7B") == 1 ]]; check "hooks installed alongside chmod-only race" $?

# Symlinked settings shared lock (74cd turn 4)
REAL8="$TMP/real8-settings.json"; printf '{"model":"linklock"}\n' > "$REAL8"
LINK8="$TMP/link8-settings.json"; ln -s "$REAL8" "$LINK8"
python3 - "$REAL8" "$TMP" <<'PY' &
import fcntl, json, os, sys, time
real, tmp = sys.argv[1:3]
lock = os.path.join(os.path.dirname(real), "." + os.path.basename(real) + ".lock")
fd = os.open(lock, os.O_CREAT | os.O_RDWR, 0o644)
fcntl.flock(fd, fcntl.LOCK_EX)
open(os.path.join(tmp, "linklock.held"), "w").close()
time.sleep(2)
d = json.load(open(real)); d["muse_edit"] = "survives"
with open(real, "w") as f: json.dump(d, f, indent=2)
open(os.path.join(tmp, "linklock.edited"), "w").close()
fcntl.flock(fd, fcntl.LOCK_UN); os.close(fd)
PY
LWRITER_PID=$!
for _ in $(seq 1 50); do [[ -f "$TMP/linklock.held" ]] && break; sleep 0.1; done
MUSE_SETTINGS="$LINK8" bash "$INSTALL" --hooks >"$TMP/run15.log" 2>&1 &
LINST_PID=$!
sleep 1
if kill -0 "$LINST_PID" 2>/dev/null; then LWAITED=0; else LWAITED=1; fi
wait "$LINST_PID"; LINST_EC=$?
wait "$LWRITER_PID" 2>/dev/null
check "symlinked-settings installer exits 0 after resolved-lock interleave" $LINST_EC
check "installer waits on RESOLVED-target lock for symlinked settings" $LWAITED
[[ -L "$LINK8" ]]; check "symlink preserved through locked install" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("muse_edit"))' "$REAL8") == survives ]]; check "edit under resolved lock survives symlinked install" $?
[[ $(managed_rust_stop_count "$REAL8") == 1 ]]; check "hooks landed in resolved target after interleave" $?

# Foreign commands with active expansion / double-slash never stripped (53ca #9)
SETTINGS9="$TMP/settings-53ca.json"; export MUSE_SETTINGS="$SETTINGS9"; SETTINGS_SAVE9="$SETTINGS"; SETTINGS="$SETTINGS9"
cat > "$SETTINGS9" <<'JSON'
{"hooks":{"Stop":[{"hooks":[
 {"type":"command","command":"/work/$PROFILE/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"\"/work/$PROFILE/clients/muse/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"//workspace/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"/tools/keep.sh"}
]}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run16.log" 2>&1; check "53ca foreign-expansion install exits 0" $?
[[ $(has_cmd '$PROFILE') == yes ]]; check "install keeps foreign commands with active \$ expansion (53ca #9)" $?
[[ $(has_cmd '//workspace/clients') == yes ]]; check "install keeps doubled-leading-slash command as foreign (53ca #9)" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run17.log" 2>&1; check "53ca foreign-expansion uninstall exits 0" $?
[[ $(has_cmd '$PROFILE') == yes && $(has_cmd '//workspace/clients') == yes && $(has_cmd '/tools/keep.sh') == yes ]]; check "uninstall keeps expansion, double-slash and keep.sh foreign entries (53ca #9)" $?
SETTINGS="$SETTINGS_SAVE9"; export MUSE_SETTINGS="$SETTINGS"

# Foreign compound commands never stripped (53ca t2 #8)
SETTINGS10="$TMP/settings-53ca-t2.json"; export MUSE_SETTINGS="$SETTINGS10"; SETTINGS_SAVE10="$SETTINGS"; SETTINGS="$SETTINGS10"
cat > "$SETTINGS10" <<'JSON'
{"hooks":{"Stop":[{"hooks":[
 {"type":"command","command":"/usr/bin/true&&/work/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"/work/{primary,backup}/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"/usr/bin/true;/work/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"'/work/{lit}/clients/muse/hooks/scripts/braind-stop-sweep.sh'"},
 {"type":"command","command":"/tools/keep.sh"}
]}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run18.log" 2>&1; check "53ca t2 compound install exits 0" $?
[[ $(has_cmd '/usr/bin/true&&/work/clients') == yes ]]; check "install keeps foreign && compound command (53ca t2 #8)" $?
[[ $(has_cmd '{primary,backup}') == yes ]]; check "install keeps foreign brace-expansion command (53ca t2 #8)" $?
[[ $(has_cmd '/usr/bin/true;/work/clients') == yes ]]; check "install keeps foreign ; compound command (53ca t2 #8)" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run19.log" 2>&1; check "53ca t2 compound uninstall exits 0" $?
[[ $(has_cmd '/usr/bin/true&&/work/clients') == yes && $(has_cmd '{primary,backup}') == yes && $(has_cmd '/usr/bin/true;/work/clients') == yes && $(has_cmd '/tools/keep.sh') == yes ]]; check "uninstall keeps compound, brace and keep.sh foreign entries (53ca t2 #8)" $?
[[ $(has_cmd '{lit}') == no ]]; check "uninstall removes single-quoted literal brace path (managed, 53ca t2 #8 control)" $?
SETTINGS="$SETTINGS_SAVE10"; export MUSE_SETTINGS="$SETTINGS"

# =====================================================================
# SECTION 2: LIVE-SHAPE FIXTURE + F1 CROSS-EVENT (full installer & Stop ops)
# =====================================================================
LEG_REPO="$TMP/legacy-repo"
LEG_STOP="$LEG_REPO/clients/muse/hooks/scripts/braind-stop-sweep.sh"
mkdir -p "$(dirname "$LEG_STOP")"
printf '#!/usr/bin/env bash\nexit 0\n' > "$LEG_STOP"
chmod +x "$LEG_STOP"
RUST_CMD="$STUB_BRAIND hook stop --harness muse"

make_live_shape(){ # writes live-shape settings.json to $1 (NO PostToolUse)
  python3 - "$1" "$LEG_STOP" "$LEG_REPO" "$STUB_BRAIND" <<'PY'
import json, sys
out_path, leg_stop, leg_repo, braind_bin = sys.argv[1:5]
doc = {
    "schema_version": 1,
    "model": "muse-wonder-full-1.0",
    "provider": "meta",
    "permissions": {"allow": ["read_file"]},
    "skills": {"enabled": True},
    "tui": {"theme": "dark"},
    "mcpServers": {
        "brains": {
            "command": braind_bin,
            "args": ["shim", "--harness", "muse"],
            "env": {"BRAIND_HOME": "/tmp/scratch-braind-home"},
        },
        "serena": {
            "command": "uvx",
            "args": ["--from", "git+https://github.com/oraios/serena", "serena", "start-mcp-server"],
        },
    },
    "hooks": {
        "SessionStart": [
            {"hooks": [{"type": "command", "command": f"{leg_repo}/clients/muse/hooks/scripts/braind-session-start.sh"}]}
        ],
        "Stop": [
            {"hooks": [{"type": "command", "command": leg_stop}]}
        ],
        "PreCompact": [
            {"hooks": [{"type": "command", "command": f"{leg_repo}/clients/muse/hooks/scripts/braind-compact-observe.sh"}]}
        ],
        "PostCompact": [
            {"hooks": [{"type": "command", "command": f"{leg_repo}/clients/muse/hooks/scripts/braind-compact-observe.sh"}]}
        ],
        "PreToolUse": [
            {"matcher": "subagent_spawn", "hooks": [{"type": "command", "command": f"{leg_repo}/clients/muse/hooks/scripts/braind-dispatch-guard.sh"}]}
        ],
    },
}
with open(out_path, "w", encoding="utf-8") as f:
    json.dump(doc, f, indent=2)
    f.write("\n")
PY
}

# F1 cross-event: live-shape + user registration of identical Rust command under PreCompact
F1_FILE="$TMP/f1-settings.json"
make_live_shape "$F1_FILE"
python3 - "$F1_FILE" "$RUST_CMD" <<'PY'
import json, sys
p, rust_cmd = sys.argv[1:3]
d = json.load(open(p))
d["hooks"]["PreCompact"].append({"hooks": [{"type": "command", "command": rust_cmd}]})
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, indent=2); f.write("\n")
PY
cp "$F1_FILE" "$TMP/f1-seed.json"

MUSE_SETTINGS="$F1_FILE" bash "$INSTALL" --hooks >"$TMP/f1-inst.log" 2>&1
check "F1 cross-event full --hooks exits 0" $?
python3 - "$F1_FILE" "$RUST_CMD" <<'PY'
import json, sys
d, cmd = json.load(open(sys.argv[1])), sys.argv[2]
assert {"hooks": [{"type": "command", "command": cmd}]} in d["hooks"]["PreCompact"], d["hooks"]["PreCompact"]
PY
check "F1: PreCompact user Rust-command group survives full --hooks value-equal" $?

MUSE_SETTINGS="$F1_FILE" bash "$INSTALL" --uninstall-hooks >"$TMP/f1-uninst.log" 2>&1
check "F1 cross-event full --uninstall-hooks exits 0" $?
python3 - "$F1_FILE" "$RUST_CMD" <<'PY'
import json, sys
d, cmd = json.load(open(sys.argv[1])), sys.argv[2]
assert d["hooks"]["PreCompact"] == [{"hooks": [{"type": "command", "command": cmd}]}], d["hooks"]
assert "Stop" not in d["hooks"]
PY
check "F1: PreCompact user Rust-command group survives full --uninstall-hooks value-equal while Stop removed" $?

# F1 cross-event with Stop-only ops: never touched
cp "$TMP/f1-seed.json" "$F1_FILE"
MUSE_SETTINGS="$F1_FILE" bash "$INSTALL" --replace-stop-hook rust >"$TMP/f1-rep.json"
check "F1: --replace-stop-hook rust exits 0" $?
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
assert a["hooks"]["PreCompact"] == b["hooks"]["PreCompact"]
assert "PostToolUse" not in a["hooks"]
PY
check "F1: PreCompact untouched and PostToolUse absent after replace rust" $?
MUSE_SETTINGS="$F1_FILE" bash "$INSTALL" --remove-stop-hook >"$TMP/f1-rem.json"
MUSE_SETTINGS="$F1_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/f1-rem.json" >"$TMP/f1-rei.json"
python3 - "$F1_FILE" "$TMP/f1-seed.json" <<'PY'
import json, sys
a, b = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
assert a["hooks"]["PreCompact"] == b["hooks"]["PreCompact"]
PY
check "F1: PreCompact untouched by remove and reinsert" $?

# =====================================================================
# SECTION 3: LIVE-SHAPE REPLACE RUST + SYMLINK + UNRELATED EDIT + LEGACY INVERSE
# =====================================================================
LS_REAL="$TMP/ls-real-settings.json"
make_live_shape "$LS_REAL"
cp "$LS_REAL" "$TMP/ls-orig.json"
chmod 640 "$LS_REAL"
LS_LINK="$TMP/ls-link-settings.json"
ln -s "$LS_REAL" "$LS_LINK"

# PATH without muse CLI: proves Stop-only ops NEVER invoke `muse skills install`!
NOMUSE_BIN="$TMP/nomuse-bin"; mkdir -p "$NOMUSE_BIN"
for tool in bash python3 dirname basename mkdir cp rm chmod stat cut grep sed jq; do
  t=$(command -v "$tool" || true)
  [[ -n "$t" ]] && ln -sf "$t" "$NOMUSE_BIN/$tool"
done

LS_ORIG_SHA=$(sha256_file "$LS_REAL")
LS_ORIG_SLICE=$(expected_slice_sha "$LS_REAL")

DRY_REP=$(PATH="$NOMUSE_BIN" BRAIND_BIN="$STUB_BRAIND" MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --dry-run --replace-stop-hook rust 2>"$TMP/ls-dry1.err")
check "replace rust --dry-run exits 0 without muse CLI on PATH" $?
[[ -n "$DRY_REP" && $(sha256_file "$LS_REAL") == "$LS_ORIG_SHA" && ! -e "$LS_REAL.bak-braind-hooks" ]]; check "replace rust --dry-run writes nothing (no file/backup)" $?

# Stale --expect-sha256 check for replace rust
python3 - "$LS_REAL" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["x_stale_rust"] = 1
with open(p, "w", encoding="utf-8") as f: json.dump(d, f, indent=2); f.write("\n")
PY
STALE_RUST_SHA=$(sha256_file "$LS_REAL")
PATH="$NOMUSE_BIN" BRAIND_BIN="$STUB_BRAIND" MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook rust --expect-sha256 "$LS_ORIG_SHA" >"$TMP/ls-stalerust.out" 2>"$TMP/ls-stalerust.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$STALE_RUST_SHA" ]]; check "R5-4: intervening edit makes --expect-sha256 refuse with sha256 unchanged (replace rust)" $?
cp "$TMP/ls-orig.json" "$LS_REAL" && chmod 640 "$LS_REAL"

APP_REP=$(PATH="$NOMUSE_BIN" BRAIND_BIN="$STUB_BRAIND" MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook rust --expect-sha256 "$LS_ORIG_SHA" 2>"$TMP/ls-app1.err")
check "replace rust apply with --expect-sha256 exits 0 without muse CLI on PATH" $?
[[ -n "$DRY_REP" && "$DRY_REP" == "$APP_REP" ]]; check "R5-4: replace rust --dry-run equals apply byte-for-byte" $?
[[ -L "$LS_LINK" ]]; check "replace rust preserves symlink (write-through to resolved target)" $?
[[ $(stat -c %a "$LS_REAL") == 640 ]]; check "replace rust preserves file permissions" $?
[[ $(json_diff_paths "$TMP/ls-orig.json" "$LS_REAL") == "hooks.Stop[0].hooks[0].command" ]]; check "replace rust JSON diff = exactly one path (Stop command)" $?

LS_AFTER_SHA=$(sha256_file "$LS_REAL")
LS_AFTER_SLICE=$(expected_slice_sha "$LS_REAL")
python3 - "$APP_REP" "$LEG_STOP" "$RUST_CMD" "$LS_ORIG_SHA" "$LS_AFTER_SHA" "$LS_ORIG_SLICE" "$LS_AFTER_SLICE" "$LS_REAL" "$TMP/ls-orig.json" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
leg, rust, bsha, asha, bsl, asl, curp, origp = sys.argv[2:10]
assert rec["before_command"] == leg, rec
assert rec["after_command"] == rust, rec
assert rec["before_sha256"] == bsha and rec["after_sha256"] == asha, rec
assert rec["slice_before_sha256"] == bsl and rec["slice_after_sha256"] == asl, rec
assert rec["noop"] is False, rec
cur, orig = json.load(open(curp)), json.load(open(origp))
assert "PostToolUse" not in cur["hooks"]
assert cur["mcpServers"] == orig["mcpServers"]
PY
check "replace rust record, slice digests (jq -cS), PostToolUse absent, mcpServers value-equal" $?

# Rerun replace rust -> convergent no-op
DRY_REP2=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --dry-run --replace-stop-hook rust)
APP_REP2=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook rust)
[[ -n "$DRY_REP2" && "$DRY_REP2" == "$APP_REP2" ]]; check "R5-4: rerun replace rust dry-run equals apply" $?
python3 - "$APP_REP2" "$LS_AFTER_SHA" "$LS_AFTER_SLICE" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["before_sha256"] == sys.argv[2] and r["after_sha256"] == sys.argv[2]
assert r["slice_before_sha256"] == sys.argv[3] and r["slice_after_sha256"] == sys.argv[3]
PY
check "replace rust rerun is convergent no-op with matching after_sha256 & slice digests" $?

# Unrelated edit -> stale --expect-sha256 refuses -> fresh preview & apply legacy=
DRY_LEG_PRE=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
python3 - "$LS_REAL" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["model"] = "muse-edited"
d["x_user_flag"] = True
with open(p, "w", encoding="utf-8") as f:
    json.dump(d, f, indent=2); f.write("\n")
PY
cp "$LS_REAL" "$TMP/ls-edited.json"
LS_EDITED_SHA=$(sha256_file "$LS_REAL")
MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" --expect-sha256 "$LS_AFTER_SHA" >"$TMP/ls-stale.out" 2>"$TMP/ls-stale.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$LS_EDITED_SHA" ]]; check "R5-4: intervening edit makes --expect-sha256 refuse with sha256 unchanged (legacy=)" $?

DRY_LEG=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
python3 - "$DRY_LEG_PRE" "$DRY_LEG" <<'PY'
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["before_sha256"] != b["before_sha256"]
assert a["slice_before_sha256"] == b["slice_before_sha256"]
assert a["slice_after_sha256"] == b["slice_after_sha256"]
PY
check "R6-F8: unrelated edit changes before_sha256 while leaving both slice digests unchanged" $?

APP_LEG=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" --expect-sha256 "$LS_EDITED_SHA")
check "replace legacy=<recorded before_command> exits 0" $?
[[ -n "$DRY_LEG" && "$DRY_LEG" == "$APP_LEG" ]]; check "R5-4: replace legacy= --dry-run equals apply byte-for-byte" $?
[[ $(json_diff_paths "$TMP/ls-edited.json" "$LS_REAL") == "hooks.Stop[0].hooks[0].command" ]]; check "replace legacy= reverts ONLY Stop command; unrelated edit survives" $?
python3 - "$LS_REAL" "$TMP/ls-orig.json" "$LEG_STOP" <<'PY'
import json, sys
cur, orig, leg = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3]
assert cur["hooks"]["Stop"][0]["hooks"][0]["command"] == leg
assert cur["model"] == "muse-edited" and cur["x_user_flag"] is True
assert cur["mcpServers"] == orig["mcpServers"] and "PostToolUse" not in cur["hooks"]
PY
check "unrelated edit & mcpServers survived replace legacy=; PostToolUse still absent" $?
LS_LEG_SHA=$(sha256_file "$LS_REAL")
DRY_LEG2=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --dry-run --replace-stop-hook "legacy=$LEG_STOP")
APP_LEG2=$(MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP")
[[ -n "$DRY_LEG2" && "$DRY_LEG2" == "$APP_LEG2" ]]; check "R5-4: rerun replace legacy= dry-run equals apply" $?
python3 - "$APP_LEG2" "$LS_LEG_SHA" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["after_sha256"] == sys.argv[2]
PY
check "replace legacy= rerun is convergent no-op" $?

# legacy= refusals
MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=/bin/true" >"$TMP/bl1.out" 2>"$TMP/bl1.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$LS_LEG_SHA" ]]; check "legacy= non-managed command refused, sha256 unchanged" $?
MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=/nonexistent/clients/muse/hooks/scripts/braind-stop-sweep.sh" >"$TMP/bl2.out" 2>"$TMP/bl2.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$LS_LEG_SHA" ]]; check "legacy= nonexistent path refused, sha256 unchanged" $?
NOEXEC_STOP="$TMP/noexec/clients/muse/hooks/scripts/braind-stop-sweep.sh"
mkdir -p "$(dirname "$NOEXEC_STOP")"; printf '#!/bin/sh\n' > "$NOEXEC_STOP"; chmod 644 "$NOEXEC_STOP"
MUSE_SETTINGS="$LS_LINK" bash "$INSTALL" --replace-stop-hook "legacy=$NOEXEC_STOP" >"$TMP/bl3.out" 2>"$TMP/bl3.err"
[[ $? -ne 0 && $(sha256_file "$LS_REAL") == "$LS_LEG_SHA" ]]; check "legacy= non-executable path refused, sha256 unchanged" $?

# =====================================================================
# SECTION 4: REMOVE ROUND TRIP (GROUP DROPPED) + UNRELATED EDIT + REINSERT
# =====================================================================
RM_FILE="$TMP/rm-settings.json"
make_live_shape "$RM_FILE"
cp "$RM_FILE" "$TMP/rm-orig.json"
RM_ORIG_SHA=$(sha256_file "$RM_FILE")
RM_ORIG_SLICE=$(expected_slice_sha "$RM_FILE")
EMPTY_SLICE=$(printf '[]' | jq -cS . | sha256sum | cut -d' ' -f1)

DRY_RM=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --dry-run --remove-stop-hook)
check "remove (group dropped) --dry-run exits 0" $?
[[ -n "$DRY_RM" && $(sha256_file "$RM_FILE") == "$RM_ORIG_SHA" && ! -e "$RM_FILE.bak-braind-hooks" ]]; check "remove --dry-run writes nothing" $?

# Stale preview refusal
python3 - "$RM_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["x_bump"] = 1
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
BUMP_SHA=$(sha256_file "$RM_FILE")
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --remove-stop-hook --expect-sha256 "$RM_ORIG_SHA" >"$TMP/rm-stale.out" 2>"$TMP/rm-stale.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$BUMP_SHA" ]]; check "R5-4: remove --expect-sha256 refuses after edit, sha256 unchanged" $?

cp "$TMP/rm-orig.json" "$RM_FILE"
APP_RM=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --remove-stop-hook --expect-sha256 "$RM_ORIG_SHA")
check "remove apply with --expect-sha256 exits 0" $?
[[ -n "$DRY_RM" && "$DRY_RM" == "$APP_RM" ]]; check "R5-4: remove --dry-run equals apply byte-for-byte" $?
printf '%s\n' "$APP_RM" > "$TMP/muse-removal-dropped.json"
AFTER_RM_SHA=$(sha256_file "$RM_FILE")
python3 - "$APP_RM" "$LEG_STOP" "$RM_ORIG_SHA" "$AFTER_RM_SHA" "$RM_ORIG_SLICE" "$EMPTY_SLICE" "$RM_FILE" "$TMP/rm-orig.json" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
leg, bsha, asha, bsl, asl, curp, origp = sys.argv[2:9]
assert rec["removed_hook"] == {"type": "command", "command": leg}, rec
assert rec["group_index"] == 0 and rec["hook_index"] == 0, rec
assert rec["group_dropped"] is True and rec["event_dropped"] is True, rec
assert rec["surviving_group_sha256"] is None and "group_fields" not in rec, rec
assert rec["before_sha256"] == bsha and rec["after_sha256"] == asha, rec
assert rec["slice_before_sha256"] == bsl and rec["slice_after_sha256"] == asl, rec
assert rec["noop"] is False, rec
cur, orig = json.load(open(curp)), json.load(open(origp))
assert "Stop" not in cur["hooks"] and "PostToolUse" not in cur["hooks"]
assert cur["mcpServers"] == orig["mcpServers"]
PY
check "remove (group dropped) record, slice digests, no group_fields, mcpServers intact" $?

# Remove rerun -> no-op
DRY_RM2=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --dry-run --remove-stop-hook)
APP_RM2=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --remove-stop-hook)
[[ -n "$DRY_RM2" && "$DRY_RM2" == "$APP_RM2" ]]; check "R5-4: rerun remove dry-run equals apply" $?
python3 - "$APP_RM2" "$AFTER_RM_SHA" "$EMPTY_SLICE" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["before_sha256"] == sys.argv[2] and r["after_sha256"] == sys.argv[2]
assert r["slice_before_sha256"] == sys.argv[3] and r["slice_after_sha256"] == sys.argv[3]
PY
check "remove rerun is convergent no-op" $?

# legacy= & rust on removed slot refuse
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" >"$TMP/rml.out" 2>"$TMP/rml.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$AFTER_RM_SHA" ]]; check "legacy= on removed slot refuses (zero matches), sha256 unchanged" $?
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --replace-stop-hook rust >"$TMP/rmr.out" 2>"$TMP/rmr.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$AFTER_RM_SHA" ]]; check "replace rust on removed slot refuses (zero matches), sha256 unchanged" $?

# Unrelated edit -> reinsert -> result == fixture + edit; reinsert again = no-op
python3 - "$RM_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p)); d["model"] = "muse-after-rm"
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
RM_EDITED_SHA=$(sha256_file "$RM_FILE")
DRY_REI=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --dry-run --reinsert-stop-hook "$TMP/muse-removal-dropped.json")
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/muse-removal-dropped.json" --expect-sha256 "$AFTER_RM_SHA" >"$TMP/rei-st.out" 2>"$TMP/rei-st.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$RM_EDITED_SHA" ]]; check "R5-4: reinsert --expect-sha256 refuses stale sha256, file unchanged" $?
APP_REI=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/muse-removal-dropped.json" --expect-sha256 "$RM_EDITED_SHA")
check "reinsert (group dropped) apply exits 0" $?
[[ -n "$DRY_REI" && "$DRY_REI" == "$APP_REI" ]]; check "R5-4: reinsert --dry-run equals apply byte-for-byte" $?
AFTER_REI_SHA=$(sha256_file "$RM_FILE")
python3 - "$RM_FILE" "$TMP/rm-orig.json" "$APP_REI" "$RM_EDITED_SHA" "$AFTER_REI_SHA" "$EMPTY_SLICE" "$RM_ORIG_SLICE" <<'PY'
import json, sys
cur, orig = json.load(open(sys.argv[1])), json.load(open(sys.argv[2]))
rec = json.loads(sys.argv[3])
bsha, asha, bsl, asl = sys.argv[4:8]
exp = dict(orig); exp["model"] = "muse-after-rm"
assert cur == exp
assert rec["noop"] is False and rec["before_sha256"] == bsha and rec["after_sha256"] == asha
assert rec["slice_before_sha256"] == bsl and rec["slice_after_sha256"] == asl
PY
check "reinsert (group dropped) restores fixture + unrelated edit, slice digests verified" $?

DRY_REI2=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --dry-run --reinsert-stop-hook "$TMP/muse-removal-dropped.json")
APP_REI2=$(MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/muse-removal-dropped.json")
[[ -n "$DRY_REI2" && "$DRY_REI2" == "$APP_REI2" ]]; check "R5-4: rerun reinsert dry-run equals apply" $?
python3 - "$APP_REI2" "$AFTER_REI_SHA" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["after_sha256"] == sys.argv[2] and r["before_sha256"] == sys.argv[2]
PY
check "reinsert rerun is convergent no-op, sha256 unchanged" $?

# Reinsert with a DIFFERENT managed Stop present refuses, sha256 unchanged
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --replace-stop-hook rust >"$TMP/rm-torust.json"
DIFF_SHA=$(sha256_file "$RM_FILE")
MUSE_SETTINGS="$RM_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/muse-removal-dropped.json" >"$TMP/rei-diff.out" 2>"$TMP/rei-diff.err"
[[ $? -ne 0 && $(sha256_file "$RM_FILE") == "$DIFF_SHA" ]]; check "reinsert with different managed Stop present refuses, sha256 unchanged" $?

# =====================================================================
# SECTION 5: R4-10 / R5-5 SURVIVING GROUP (with SENTINEL_SIBLING_s3cret)
# =====================================================================
SURV_FILE="$TMP/surv-settings.json"
make_live_shape "$SURV_FILE"
python3 - "$SURV_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"][0]["hooks"].append({"type": "command", "command": "/opt/sibling.sh --token=SENTINEL_SIBLING_s3cret"})
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
cp "$SURV_FILE" "$TMP/surv-orig.json"

# R6-F8: editing the sibling hook changes before_sha256 while leaving BOTH slice digests unchanged!
DRY_SIB_A=$(MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --dry-run --replace-stop-hook rust)
python3 - "$SURV_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"][0]["hooks"][1]["command"] = "/opt/sibling.sh --token=SENTINEL_SIBLING_s3cret --v2"
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
DRY_SIB_B=$(MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --dry-run --replace-stop-hook rust)
python3 - "$DRY_SIB_A" "$DRY_SIB_B" <<'PY'
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["before_sha256"] != b["before_sha256"]
assert a["slice_before_sha256"] == b["slice_before_sha256"]
assert a["slice_after_sha256"] == b["slice_after_sha256"]
PY
check "R6-F8: sibling hook edit changes before_sha256, keeps both slice digests unchanged" $?

# Restore clean surviving-group fixture and test remove + prepend + digest-bound reinsert
cp "$TMP/surv-orig.json" "$SURV_FILE"
SURV_REM=$(MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --remove-stop-hook)
check "R4-10/R5-5: remove from surviving group exits 0" $?
printf '%s\n' "$SURV_REM" > "$TMP/surv-rem.json"
[[ "$SURV_REM" != *SENTINEL_SIBLING_s3cret* ]]; check "R5-5: SENTINEL_SIBLING_s3cret appears NOWHERE in printed removal record" $?
EXP_GDIGEST=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(json.dumps(d["hooks"]["Stop"][0]))' "$SURV_FILE" | jq -cS . | sha256sum | cut -d' ' -f1)
python3 - "$SURV_REM" "$EXP_GDIGEST" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
assert rec["group_dropped"] is False and rec["event_dropped"] is False
assert rec["surviving_group_sha256"] == sys.argv[2], (rec["surviving_group_sha256"], sys.argv[2])
assert "group_fields" not in rec
PY
check "R5-5: surviving_group_sha256 matches jq -cS digest and no group_fields key" $?
cp "$SURV_FILE" "$TMP/surv-after-rem.json"

# Prepend a foreign Stop group -> surviving group shifts 0 -> 1 -> reinsert lands in index 1!
python3 - "$SURV_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"].insert(0, {"hooks": [{"type": "command", "command": "/opt/prepended-foreign.sh"}]})
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
cp "$SURV_FILE" "$TMP/surv-prepended.json"
SURV_REI=$(MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/surv-rem.json")
check "R4-10/R5-5: reinsert after prepending foreign group exits 0" $?
python3 - "$SURV_FILE" "$TMP/surv-prepended.json" "$LEG_STOP" "$SURV_REI" <<'PY'
import json, sys
cur, prep, leg, rec = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), sys.argv[3], json.loads(sys.argv[4])
assert cur["hooks"]["Stop"][0] == prep["hooks"]["Stop"][0], "prepended group must stay value-equal"
assert cur["hooks"]["Stop"][1]["hooks"][0] == {"type": "command", "command": leg}, cur["hooks"]["Stop"][1]
assert cur["hooks"]["Stop"][1]["hooks"][1]["command"] == "/opt/sibling.sh --token=SENTINEL_SIBLING_s3cret"
assert rec["inserted_at"] == {"group_index": 1, "hook_index": 0}, rec
PY
check "R4-10/R5-5: owned lands back in original group (now index 1) at hook_index 0; prepended group value-equal" $?

# Variant 1: survivor edited -> refuse, sha256 unchanged, sentinel absent from stderr
cp "$TMP/surv-after-rem.json" "$SURV_FILE"
python3 - "$SURV_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"][0]["hooks"][0]["command"] = "/opt/sibling-edited.sh --token=SENTINEL_SIBLING_s3cret"
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
ED_SURV_SHA=$(sha256_file "$SURV_FILE")
MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/surv-rem.json" >"$TMP/sv1.out" 2>"$TMP/sv1.err"
EC_SV1=$?
[[ $EC_SV1 -ne 0 && $(sha256_file "$SURV_FILE") == "$ED_SURV_SHA" ]] && ! grep -q "SENTINEL_SIBLING_s3cret" "$TMP/sv1.err" "$TMP/sv1.out"
check "R4-10/R5-5: edited survivor refuses with sha256 unchanged and no sentinel leak" $?

# Variant 2: second group value-equal to survivor -> ambiguous refusal, candidate indexes only, no sentinel
cp "$TMP/surv-after-rem.json" "$SURV_FILE"
python3 - "$SURV_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"].append(json.loads(json.dumps(d["hooks"]["Stop"][0])))
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
AMB_SHA=$(sha256_file "$SURV_FILE")
MUSE_SETTINGS="$SURV_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/surv-rem.json" >"$TMP/sv2.out" 2>"$TMP/sv2.err"
EC_SV2=$?
[[ $EC_SV2 -ne 0 && $(sha256_file "$SURV_FILE") == "$AMB_SHA" ]] && grep -q "0, 1" "$TMP/sv2.err" && ! grep -q "SENTINEL_SIBLING_s3cret" "$TMP/sv2.err" "$TMP/sv2.out"
check "R4-10/R5-5: duplicate survivor refuses (ambiguous, candidate indexes [0, 1] only, no sentinel), sha256 unchanged" $?

# =====================================================================
# SECTION 6: F2 USER-FIELD GROUP (with SENTINEL_FIELD_s3cret)
# =====================================================================
F2_FILE="$TMP/f2-settings.json"
make_live_shape "$F2_FILE"
python3 - "$F2_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"] = [{"matcher": "SENTINEL_FIELD_s3cret", "hooks": d["hooks"]["Stop"][0]["hooks"]}]
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
cp "$F2_FILE" "$TMP/f2-orig.json"
F2_ORIG_SHA=$(sha256_file "$F2_FILE")

# R6-F8: editing user group field (`matcher`) changes before_sha256 while leaving BOTH slice digests unchanged!
DRY_UF_A=$(MUSE_SETTINGS="$F2_FILE" bash "$INSTALL" --dry-run --replace-stop-hook rust)
python3 - "$F2_FILE" <<'PY'
import json, sys
p = sys.argv[1]; d = json.load(open(p))
d["hooks"]["Stop"][0]["matcher"] = "SENTINEL_FIELD_s3cret_v2"
with open(p, "w") as f: json.dump(d, f, indent=2); f.write("\n")
PY
DRY_UF_B=$(MUSE_SETTINGS="$F2_FILE" bash "$INSTALL" --dry-run --replace-stop-hook rust)
python3 - "$DRY_UF_A" "$DRY_UF_B" <<'PY'
import json, sys
a, b = json.loads(sys.argv[1]), json.loads(sys.argv[2])
assert a["before_sha256"] != b["before_sha256"]
assert a["slice_before_sha256"] == b["slice_before_sha256"]
assert a["slice_after_sha256"] == b["slice_after_sha256"]
PY
check "R6-F8: user group field edit changes before_sha256, keeps both slice digests unchanged" $?

# Restore clean F2 fixture: remove keeps {matcher, hooks:[]}, no sentinel in record; reinsert restores byte-equal!
cp "$TMP/f2-orig.json" "$F2_FILE"
F2_REM=$(MUSE_SETTINGS="$F2_FILE" bash "$INSTALL" --remove-stop-hook)
check "F2: remove on user-field group exits 0" $?
printf '%s\n' "$F2_REM" > "$TMP/f2-rem.json"
[[ "$F2_REM" != *SENTINEL_FIELD_s3cret* ]]; check "F2: SENTINEL_FIELD_s3cret appears NOWHERE in printed removal record" $?
EXP_F2_GDIGEST=$(printf '{"matcher":"SENTINEL_FIELD_s3cret","hooks":[]}' | jq -cS . | sha256sum | cut -d' ' -f1)
python3 - "$F2_REM" "$F2_FILE" "$EXP_F2_GDIGEST" <<'PY'
import json, sys
rec = json.loads(sys.argv[1])
doc = json.load(open(sys.argv[2]))
assert rec["group_dropped"] is False and rec["event_dropped"] is False, rec
assert rec["surviving_group_sha256"] == sys.argv[3], rec
assert "group_fields" not in rec
assert doc["hooks"]["Stop"] == [{"matcher": "SENTINEL_FIELD_s3cret", "hooks": []}], doc["hooks"]["Stop"]
PY
check "F2: user-field group stays as {matcher, hooks: []}, group_dropped=false, surviving_group_sha256 matches" $?

F2_REI=$(MUSE_SETTINGS="$F2_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/f2-rem.json")
check "F2: reinsert into user-field group exits 0" $?
cmp -s "$F2_FILE" "$TMP/f2-orig.json"; check "F2: reinsert restores user-field fixture BYTE-EQUAL" $?
F2_REI2=$(MUSE_SETTINGS="$F2_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/f2-rem.json")
python3 - "$F2_REI2" "$F2_ORIG_SHA" <<'PY'
import json, sys
r = json.loads(sys.argv[1])
assert r["noop"] is True and r["before_sha256"] == sys.argv[2] and r["after_sha256"] == sys.argv[2]
PY
check "F2: reinsert rerun is convergent no-op, sha256 unchanged" $?

# =====================================================================
# SECTION 7: DUPLICATE MANAGED STOP + FOREIGN HOOK IN MANAGED GROUP
# =====================================================================
DUP_FILE="$TMP/dup-settings.json"
cat > "$DUP_FILE" <<JSON
{
  "hooks": {
    "Stop": [
      {"hooks": [
        {"type": "command", "command": "/opt/user-foreign.sh"},
        {"type": "command", "command": "$LEG_STOP"}
      ]},
      {"hooks": [
        {"type": "command", "command": "$RUST_CMD"}
      ]}
    ]
  }
}
JSON
DUP_SHA=$(sha256_file "$DUP_FILE")
MUSE_SETTINGS="$DUP_FILE" bash "$INSTALL" --replace-stop-hook rust >"$TMP/d1.out" 2>"$TMP/d1.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: replace rust refuses, sha256 unchanged" $?
MUSE_SETTINGS="$DUP_FILE" bash "$INSTALL" --replace-stop-hook "legacy=$LEG_STOP" >"$TMP/d2.out" 2>"$TMP/d2.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: replace legacy= refuses, sha256 unchanged" $?
MUSE_SETTINGS="$DUP_FILE" bash "$INSTALL" --remove-stop-hook >"$TMP/d3.out" 2>"$TMP/d3.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: remove refuses, sha256 unchanged" $?
MUSE_SETTINGS="$DUP_FILE" bash "$INSTALL" --reinsert-stop-hook "$TMP/muse-removal-dropped.json" >"$TMP/d4.out" 2>"$TMP/d4.err"
[[ $? -ne 0 && $(sha256_file "$DUP_FILE") == "$DUP_SHA" ]]; check "duplicate managed Stop: reinsert refuses, sha256 unchanged" $?

# =====================================================================
# SECTION 8: CLI option errors & BRAIND_BIN resolution refusal
# =====================================================================
bash "$INSTALL" --hooks --uninstall-hooks >"$TMP/o1.log" 2>&1; [[ $? -eq 2 ]]; check "--hooks + --uninstall-hooks refused (exit 2)" $?
bash "$INSTALL" --hooks --replace-stop-hook rust >"$TMP/o2.log" 2>&1; [[ $? -eq 2 ]]; check "--hooks + --replace-stop-hook refused (exit 2)" $?
bash "$INSTALL" --uninstall-hooks --remove-stop-hook >"$TMP/o3.log" 2>&1; [[ $? -eq 2 ]]; check "--uninstall-hooks + --remove-stop-hook refused (exit 2)" $?
bash "$INSTALL" --replace-stop-hook rust --remove-stop-hook >"$TMP/o4.log" 2>&1; [[ $? -eq 2 ]]; check "--replace-stop-hook + --remove-stop-hook refused (exit 2)" $?
bash "$INSTALL" --remove-stop-hook --reinsert-stop-hook "$TMP/muse-removal-dropped.json" >"$TMP/o5.log" 2>&1; [[ $? -eq 2 ]]; check "--remove-stop-hook + --reinsert-stop-hook refused (exit 2)" $?
bash "$INSTALL" --rustfmt-hook --replace-stop-hook rust >"$TMP/o6.log" 2>&1; [[ $? -eq 2 ]]; check "--rustfmt-hook + --replace-stop-hook refused (exit 2)" $?
bash "$INSTALL" --hooks --expect-sha256 deadbeef >"$TMP/o7.log" 2>&1; [[ $? -eq 2 ]]; check "--expect-sha256 with --hooks refused (exit 2)" $?
bash "$INSTALL" --replace-stop-hook bogus >"$TMP/o8.log" 2>&1; [[ $? -eq 2 ]]; check "--replace-stop-hook bogus refused (exit 2)" $?
bash "$INSTALL" --bogus >"$TMP/o9.log" 2>&1; [[ $? -eq 2 ]]; check "unknown option refused (exit 2)" $?

NOBIN_FILE="$TMP/nobin-settings.json"; make_live_shape "$NOBIN_FILE"
NOBIN_SHA=$(sha256_file "$NOBIN_FILE")
env -i HOME="$HOME" PATH="$NOMUSE_BIN" MUSE_SETTINGS="$NOBIN_FILE" bash "$INSTALL" --replace-stop-hook rust >"$TMP/nb.out" 2>"$TMP/nb.err"
[[ $? -ne 0 && $(sha256_file "$NOBIN_FILE") == "$NOBIN_SHA" ]]; check "missing BRAIND_BIN and no braind on PATH refused, file unchanged" $?

# =====================================================================
# SECTION 9: SHIPPED-SNIPPET CHECK (separate; item 62 REMOVE flips this)
# =====================================================================
python3 - "$MUSE_DIR/hooks/hooks.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
desc = doc.get("description", "")
assert "default-on" in desc.lower(), desc
assert "BRAIND_STOP_SWEEP=0" in desc, desc
stop = doc["hooks"]["Stop"]
assert len(stop) == 1 and len(stop[0]["hooks"]) == 1, stop
assert stop[0]["hooks"][0]["type"] == "command"
assert stop[0]["hooks"][0]["command"] == '"$BRAIND_BIN" hook stop --harness muse', stop
PY
check "shipped hooks/hooks.json carries Rust Stop command and default-on/BRAIND_STOP_SWEEP=0 description" $?

SHIP_SETTINGS="$TMP/ship-settings.json"; printf '{}\n' > "$SHIP_SETTINGS"
env -u BRAIND_HOOKS_SNIPPET MUSE_SETTINGS="$SHIP_SETTINGS" BRAIND_BIN="$STUB_BRAIND" bash "$INSTALL" --hooks >"$TMP/ship.log" 2>&1
check "default install --hooks (shipped snippet) exits 0" $?
[[ $(managed_rust_stop_count "$SHIP_SETTINGS") == 1 ]]; check "shipped snippet install lands Rust Stop command" $?

# =====================================================================
# SECTION 10: DEFAULT SETTINGS PATH follows XDG_CONFIG_HOME, as Muse does
# =====================================================================
XHOME="$TMP/xdg-home"; XCFG="$TMP/xdg-config"; mkdir -p "$XHOME" "$XCFG/muse"
printf '{}\n' > "$XCFG/muse/settings.json"
xdg_run(){ env -u MUSE_SETTINGS -u BRAIND_HOOKS_SNIPPET HOME="$XHOME" XDG_CONFIG_HOME="$XCFG" bash "$INSTALL" "$@" >"$TMP/xdg.log" 2>&1; }
xdg_run --hooks; check "XDG_CONFIG_HOME: --hooks exits 0" $?
[[ $(managed_rust_stop_count "$XCFG/muse/settings.json") == 1 ]]; check "XDG_CONFIG_HOME: hooks land in the settings Muse reads" $?
[[ ! -e "$XHOME/.config/muse/settings.json" ]]; check "XDG_CONFIG_HOME: nothing written under \$HOME/.config" $?
xdg_run --remove-stop-hook; check "XDG_CONFIG_HOME: a Stop-only op exits 0" $?
[[ $(managed_rust_stop_count "$XCFG/muse/settings.json") == 0 ]]; check "XDG_CONFIG_HOME: the Stop-only op edits the same file" $?
xdg_run --uninstall-hooks; check "XDG_CONFIG_HOME: --uninstall-hooks exits 0" $?
python3 -c 'import json,sys; sys.exit(1 if json.load(open(sys.argv[1])).get("hooks") else 0)' "$XCFG/muse/settings.json"
check "XDG_CONFIG_HOME: uninstall clears the hooks Muse reads" $?
# An empty XDG_CONFIG_HOME is unset (XDG base directory rule).
env -u MUSE_SETTINGS -u BRAIND_HOOKS_SNIPPET HOME="$XHOME" XDG_CONFIG_HOME= bash "$INSTALL" --hooks >"$TMP/xdg.log" 2>&1
[[ $(managed_rust_stop_count "$XHOME/.config/muse/settings.json") == 1 ]]; check "empty XDG_CONFIG_HOME: hooks land under \$HOME/.config" $?

# =====================================================================
# SECTION 11: VALUES THE INSTALLER DOES NOT OWN SURVIVE THE MERGE
# =====================================================================
ODD="$TMP/odd-settings.json"
ODD_HOOKS='{"X":{"a":1},"Y":[],"Z":"text","W":null}'
printf '{"hooks":%s}\n' "$ODD_HOOKS" >"$ODD"
same_odd(){ python3 -c 'import json,sys
h=json.load(open(sys.argv[1]))["hooks"]; want=json.loads(sys.argv[2])
sys.exit(0 if all(k in h and h[k]==v for k,v in want.items()) else 1)' "$ODD" "$ODD_HOOKS"; }
MUSE_SETTINGS="$ODD" bash "$INSTALL" --uninstall-hooks >"$TMP/odd.log" 2>&1; check "odd values: --uninstall-hooks exits 0" $?
same_odd; check "odd values: non-list and empty-list events survive uninstall" $?
MUSE_SETTINGS="$ODD" bash "$INSTALL" --hooks >"$TMP/odd.log" 2>&1; check "odd values: --hooks exits 0" $?
same_odd; check "odd values: they survive install" $?
[[ $(managed_rust_stop_count "$ODD") == 1 ]]; check "odd values: the managed hooks are still installed" $?
# An event the installer has to add to cannot be merged unless it is a list.
printf '{"hooks":{"Stop":{"a":1}}}\n' >"$ODD"; ODD_SHA=$(sha256_file "$ODD")
MUSE_SETTINGS="$ODD" bash "$INSTALL" --hooks >"$TMP/odd.log" 2>&1; [[ $? -ne 0 ]]; check "non-list Stop: --hooks refuses" $?
grep -q "hooks.Stop is not a list" "$TMP/odd.log"; check "non-list Stop: the refusal names the key" $?
[[ $(sha256_file "$ODD") == "$ODD_SHA" ]]; check "non-list Stop: settings unchanged" $?
printf '{"hooks":[]}\n' >"$ODD"; ODD_SHA=$(sha256_file "$ODD")
MUSE_SETTINGS="$ODD" bash "$INSTALL" --uninstall-hooks >"$TMP/odd.log" 2>&1; [[ $? -ne 0 && $(sha256_file "$ODD") == "$ODD_SHA" ]]; check "non-object hooks: refused and unchanged" $?

bash -n "$INSTALL" 2>/dev/null; check "bash -n install.sh" $?
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
