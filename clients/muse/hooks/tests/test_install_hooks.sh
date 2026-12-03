#!/usr/bin/env bash
# Installer contract tests for clients/muse/install.sh --hooks (74cd H4+M):
# exact installer-owned identities only, original backup preserved,
# selective uninstall, atomic settings write, shell-quoted checkout paths,
# rustfmt behind a separate opt-in. The `muse` CLI is stubbed (skills
# install is a no-op); settings live in a temp file via MUSE_SETTINGS.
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
export PATH="$TMP/bin:$PATH"
SETTINGS="$TMP/settings.json"
export MUSE_SETTINGS="$SETTINGS"
INSTALL="$MUSE_DIR/install.sh"
jget(){ python3 -c "$1" "$SETTINGS"; }
has_cmd(){ python3 - "$SETTINGS" "$1" <<'PY'
import json,sys
s=json.load(open(sys.argv[1])); needle=sys.argv[2]
found=[h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])]
print("yes" if any(needle in c for c in found) else "no")
PY
}

# Seed: foreign hooks incl. same-directory custom script, a user wrapper
# around a shipped script, an unrelated hook, plus a stale exact managed one.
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
[[ $(has_cmd "/old/checkout/") == no ]]; check "stale exact managed entry replaced (H4)" $?
[[ $(has_cmd "braind-stop-sweep.sh") == yes ]]; check "managed Stop installed" $?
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
COUNT_STOP=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print(sum(1 for g in s["hooks"]["Stop"] for h in g["hooks"] if "braind-stop-sweep.sh" in h["command"] and "wrapper" not in h["command"]))' "$SETTINGS")
[[ "$COUNT_STOP" == 1 ]]; check "exactly one managed Stop after reinstall ($COUNT_STOP)" $?
python3 -c 'import json,sys; p=sys.argv[1]; s=json.load(open(p)); s["user_edit"]=42; json.dump(s,open(p,"w"),indent=2)' "$SETTINGS"
bash "$INSTALL" --hooks >"$TMP/run3.log" 2>&1; check "reinstall after user edit exits 0" $?
[[ $(md5sum "$BAK" | cut -d' ' -f1) == "$BAK_SUM" ]]; check "original backup unchanged across reinstalls (M)" $?
[[ $(jget 'import json,sys; print(json.load(open(sys.argv[1])).get("user_edit"))') == 42 ]]; check "intervening user edit preserved on reinstall" $?

# rustfmt opt-in, then default reinstall removes it again (managed strip)
bash "$INSTALL" --hooks --rustfmt-hook >"$TMP/run4.log" 2>&1; check "--rustfmt-hook install exits 0" $?
[[ $(has_cmd "rustfmt-on-write.sh") == yes ]]; check "rustfmt installed with --rustfmt-hook (M opt-in)" $?
bash "$INSTALL" --hooks >"$TMP/run5.log" 2>&1
[[ $(has_cmd "rustfmt-on-write.sh") == no ]]; check "default --hooks reinstall removes managed rustfmt (M)" $?

# Selective uninstall: managed gone, foreign + user edits intact
bash "$INSTALL" --uninstall-hooks >"$TMP/run6.log" 2>&1; check "--uninstall-hooks exits 0" $?
EXACT_LEFT=$(python3 - "$SETTINGS" <<'PY'
import json,os,shlex,sys
s=json.load(open(sys.argv[1]))
managed={"braind-session-start.sh","braind-stop-sweep.sh","braind-compact-observe.sh","braind-dispatch-guard.sh","braind-dispatch-return.sh","rustfmt-on-write.sh"}
left=0
for gs in (s.get("hooks") or {}).values():
    for g in gs:
        for h in g.get("hooks",[]):
            try: toks=shlex.split(h.get("command",""))
            except ValueError: toks=[]
            if len(toks)==1 and os.path.basename(toks[0]) in managed: left+=1
print(left)
PY
)
[[ "$EXACT_LEFT" == 0 ]]; check "uninstall removed every managed entry ($EXACT_LEFT left) (M)" $?
FOREIGN_KEPT=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); cs=[h["command"] for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])]; print(sum(1 for c in cs if "user-audit" in c or "keep.sh" in c or "my-wrapper" in c))' "$SETTINGS")
[[ "$FOREIGN_KEPT" == 3 ]]; check "uninstall keeps all 3 foreign entries ($FOREIGN_KEPT) (M)" $?
[[ $(jget 'import json,sys; print(json.load(open(sys.argv[1])).get("user_edit"))') == 42 ]]; check "uninstall preserves user settings edits (M)" $?

# Shell-quoting: install from a checkout path with space, $ and quote;
# the installed command must actually execute the script.
WEIRD="$TMP/we ird \$'q/checkout"
mkdir -p "$WEIRD/clients"
cp -r "$MUSE_DIR" "$WEIRD/clients/muse"
SETTINGS2="$TMP/settings2.json"; printf '{}\n' > "$SETTINGS2"
MUSE_SETTINGS="$SETTINGS2" bash "$WEIRD/clients/muse/install.sh" --hooks >"$TMP/run7.log" 2>&1
check "install from weird path exits 0 (see run7.log)" $?
CMD=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print([h["command"] for g in s["hooks"]["SessionStart"] for h in g["hooks"]][0])' "$SETTINGS2")
OUT=$(printf '%s' '{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}' | BRAIND_HOME="$TMP/h" bash -c "$CMD" 2>/dev/null)
[[ "$OUT" == *'SessionStart'* ]]; check "installed command executes from space/\$/quote path (M shell-quoting)" $?

# --- Literal ownership (74cd): near-miss identities are FOREIGN and kept.
# The installer owns only the exact absolute, normalized, single-token
# path it writes itself. A regex with unescaped dots, a relative path, a
# doubled slash, or the unresolved $BRAIND_REPO snippet form must never
# be treated as managed (never stripped, never uninstalled).
SETTINGS_SAVE="$SETTINGS"
SETTINGS="$TMP/settings-literal.json"; export MUSE_SETTINGS="$SETTINGS"
cat > "$SETTINGS" <<'JSON'
{"hooks":{"Stop":[{"hooks":[
 {"type":"command","command":"\"/workspace/clients/muse/hooks/scripts/braind-stop-sweepXsh\""},
 {"type":"command","command":"relative/clients/muse/hooks/scripts/braind-stop-sweep.sh"},
 {"type":"command","command":"\"/workspace//clients/muse/hooks/scripts/braind-stop-sweep.sh\""},
 {"type":"command","command":"\"$BRAIND_REPO/clients/muse/hooks/scripts/braind-stop-sweep.sh\""}
]}]}}
JSON
bash "$INSTALL" --hooks >"$TMP/run8.log" 2>&1; check "literal-ownership install exits 0" $?
[[ $(has_cmd "braind-stop-sweepXsh") == yes ]]; check "near-miss name (dot wildcard) kept as foreign (literal ownership)" $?
[[ $(has_cmd "relative/clients") == yes ]]; check "relative-path lookalike kept as foreign (literal ownership)" $?
[[ $(has_cmd "/workspace//clients") == yes ]]; check "double-slash lookalike kept as foreign (literal ownership)" $?
[[ $(has_cmd 'BRAIND_REPO') == yes ]]; check "unresolved \$BRAIND_REPO snippet kept as foreign (literal ownership)" $?
bash "$INSTALL" --uninstall-hooks >"$TMP/run9.log" 2>&1; check "literal-ownership uninstall exits 0" $?
[[ $(has_cmd "braind-stop-sweepXsh") == yes && $(has_cmd "relative/clients") == yes && $(has_cmd "/workspace//clients") == yes && $(has_cmd 'BRAIND_REPO') == yes ]]; check "uninstall keeps all 4 near-miss foreign entries (literal ownership)" $?
SETTINGS="$SETTINGS_SAVE"; export MUSE_SETTINGS="$SETTINGS"

# --- Symlinked settings (atomic write): install must update the target
# and preserve the symlink, not replace the link with a regular file.
REAL="$TMP/real-settings.json"; printf '{"model":"linkme"}\n' > "$REAL"
LINK="$TMP/link-settings.json"; ln -s "$REAL" "$LINK"
MUSE_SETTINGS="$LINK" bash "$INSTALL" --hooks >"$TMP/run10.log" 2>&1; check "symlinked-settings install exits 0" $?
[[ -L "$LINK" ]]; check "settings symlink preserved after install (atomic write)" $?
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("model"))' "$REAL") == linkme ]]; check "symlink target keeps foreign keys" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$REAL") == yes ]]; check "managed hooks landed in symlink target" $?

# --- Concurrent settings safety: parallel first-time installs must not
# corrupt settings, duplicate managed entries, drop foreign hooks, or
# overwrite the original backup with an already-hooked file.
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
CONC_STOP=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print(sum(1 for g in s["hooks"]["Stop"] for h in g["hooks"] if "braind-stop-sweep.sh" in h["command"]))' "$SETTINGS4")
[[ "$CONC_STOP" == 1 ]]; check "exactly one managed Stop after concurrent installs ($CONC_STOP)" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("/tools/keep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS4") == yes ]]; check "foreign hook kept across concurrent installs" $?
[[ -f "$SETTINGS4.bak-braind-hooks" && $(md5sum "$SETTINGS4.bak-braind-hooks" | cut -d' ' -f1) == "$SEED_SUM" ]]; check "concurrent first installs preserve ORIGINAL backup bytes" $?

# --- Weird-path Stop hook executes; weird-path uninstall strips managed
CMDSTOP=$(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print([h["command"] for g in s["hooks"]["Stop"] for h in g["hooks"]][0])' "$SETTINGS2")
OUT=$(printf '%s' '{"hook_event_name":"Stop","stop_hook_active":false,"cwd":"/tmp","session_id":"s1","transcript_path":null}' | BRAIND_HOME="$TMP/h" bash -c "$CMDSTOP" 2>/dev/null); ECW=$?
[[ $ECW -eq 0 ]]; check "installed Stop command executes from space/\$/quote path (exit 0)" $?
MUSE_SETTINGS="$SETTINGS2" bash "$WEIRD/clients/muse/install.sh" --uninstall-hooks >"$TMP/run11.log" 2>&1; check "weird-path uninstall exits 0" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS2") == no ]]; check "weird-path uninstall removed managed Stop (quoted identity parsed)" $?

# --- Muse settings-writer coordination (74cd turn 3): Muse guards
# settings writes with the .settings.json.lock flock beside the file.
# The installer must hold that same lock across its read-modify-write,
# so it waits while Muse (simulated) edits under the lock, and the
# edit made under the lock survives next to the hook changes.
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
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS5") == yes ]]; check "hooks installed alongside interleaved muse edit" $?

# --- Uncooperative writer between read and rename (74cd turn 3): a
# writer ignoring every lock rewrites settings while the installer is
# mid-transaction (detected via the same-directory temp file; a padded
# settings body widens the dump window). The content recheck must
# recompute from the fresh bytes — the racing edit and the hooks both
# survive — instead of clobbering or failing.
SETTINGS6="$TMP/settings-race.json"
python3 -c 'import json,sys; json.dump({"model":"racy","pad":"x"*3000000}, open(sys.argv[1],"w"))' "$SETTINGS6"
# The racing writer's replacement content is prepared up front so its
# commit is a single rename that lands inside the installer's dump
# window (before the recheck), not after the installer's own rename.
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
    sys.exit(3)  # never saw the installer mid-transaction
shutil.copyfile(prepared, settings + ".race-tmp")
os.replace(settings + ".race-tmp", settings)  # atomic, like a real settings writer
open(os.path.join(tmp, "race.fired"), "w").close()
PY
RACE_PID=$!
MUSE_SETTINGS="$SETTINGS6" bash "$INSTALL" --hooks >"$TMP/run13.log" 2>&1
check "installer exits 0 despite uncooperative mid-transaction writer (retry)" $?
wait "$RACE_PID"; RACE_EC=$?
check "racing writer provably fired mid-transaction (not vacuous)" $RACE_EC
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("race_edit"))' "$SETTINGS6") == survives ]]; check "uncooperative mid-transaction edit survives (recheck+retry)" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS6") == yes ]]; check "hooks installed alongside racing edit" $?

# --- Merge retry preserves permission TIGHTENING (74cd turn 4): the
# racing writer changes a key AND tightens 0644 -> 0600; the retry
# must refresh bytes+metadata together so the replacement keeps 0600.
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

# --- Chmod-only race (74cd turn 5 #2): the racing writer changes
# ONLY the mode (0644 -> 0600), no bytes. The final comparison must
# compare the complete (bytes, mode) snapshot and retry, or the
# replacement resurrects 0644 and undoes the tightening it observed.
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
os.chmod(settings, 0o600)  # permissions only; bytes untouched
open(os.path.join(tmp, "chmod-race.fired"), "w").close()
PY
CRACE_PID=$!
MUSE_SETTINGS="$SETTINGS7B" bash "$INSTALL" --hooks >"$TMP/run14b.log" 2>&1
check "installer exits 0 despite chmod-only race (retry)" $?
wait "$CRACE_PID"; check "chmod-only writer provably fired mid-transaction (not vacuous)" $?
[[ $(stat -c %a "$SETTINGS7B") == 600 ]]; check "chmod-only 0644->0600 tightening preserved ((bytes,mode) snapshot retry)" $?
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$SETTINGS7B") == yes ]]; check "hooks installed alongside chmod-only race" $?

# --- Symlinked settings shared lock (74cd turn 4): native Muse 1.4.25
# resolves the settings symlink before deriving .<name>.lock (verified
# 2026-11-27: scratch-HOME `muse mcp add` through a symlink created
# dotfiles/.real-settings.json.lock and blocked while it was held).
# The installer must wait on the RESOLVED-target lock, keep the
# symlink, and preserve an edit made under that lock.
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
[[ $(python3 -c 'import json,sys; s=json.load(open(sys.argv[1])); print("yes" if any("braind-stop-sweep.sh" in h.get("command","") for gs in (s.get("hooks") or {}).values() for g in gs for h in g.get("hooks",[])) else "no")' "$REAL8") == yes ]]; check "hooks landed in resolved target after interleave" $?

# --- Foreign commands never stripped (53ca #9): a command whose
# path selects its checkout at execution time via shell expansion,
# or that hides behind a doubled leading separator, is not an
# exact installer-owned identity. Both install and uninstall keep
# them; a literal single-quoted path containing $ (the shape this
# installer itself writes from a weird checkout) stays managed.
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

# --- Foreign compound commands never stripped (53ca t2 #8):
# shlex treats a no-space compound as one token, so an unquoted
# shell operator or brace expansion must itself disqualify the
# command. A single-quoted literal containing braces (the shape
# this installer writes from such a checkout) stays managed.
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

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
