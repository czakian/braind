#!/usr/bin/env bash
# Scratch proofs for item 6 remainder: docs/BRAIND.md (L1) +
# clients/braind-md/install.sh digest-safe copy into the selected
# braind home, the L0 home-pointer hint, and the root install.sh
# wiring. Never touches the real HOME: one checked scratch root is
# allocated first and every home, prefix, stub and log lives beneath
# it; the root-run section puts a RECORDING muse stub (plus cargo /
# systemctl / ss stubs) FIRST ON PATH so the host launcher, the real
# systemd user manager and the network are never invoked. Nothing in
# this suite publishes anything live (owner gate item 14).
#   clients/braind-md/test_install.sh
set -uo pipefail
unset BRAIND_HOME CODEX_HOME AGY_CONFIG_DIR AGY_SKILLS_DIR XDG_CONFIG_HOME BRAIND_GRPC_URL PI_CODING_AGENT_DIR CARGO_TARGET_DIR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
INSTALL="$ROOT/install.sh"
AGENTS_INSTALL="$REPO/clients/agents/install.sh"
ROOT_INSTALL="$REPO/install.sh"
SRC="$REPO/docs/BRAIND.md"

SCRATCH="$(mktemp -d)" || { echo "test: cannot allocate scratch root" >&2; exit 1; }
case "$SCRATCH" in /*) ;; *) echo "test: scratch root not absolute: $SCRATCH" >&2; exit 1 ;; esac
[ -d "$SCRATCH" ] || { echo "test: scratch root missing: $SCRATCH" >&2; exit 1; }
DUMMY_BIN="$SCRATCH/.dummy-target-created"
cleanup() {
  if [ -e "$DUMMY_BIN" ]; then rm -f "$REPO/target/release/braind"; fi
  rm -rf -- "$SCRATCH"
}
trap cleanup EXIT

PASS=0 FAIL=0
ok()   { PASS=$((PASS+1)); echo "ok   - $1"; }
bad()  { FAIL=$((FAIL+1)); echo "FAIL - $1" >&2; }
check(){ if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got [$2] want [$3])"; fi; }
check_ne(){ if [ "$2" != "$3" ]; then ok "$1"; else bad "$1 (got [$2], wanted anything else)"; fi; }
has()  { if grep -qF -- "$2" "$3" 2>/dev/null; then ok "$1"; else bad "$1"; fi; }
lacks(){ if grep -qF -- "$2" "$3" 2>/dev/null; then bad "$1"; else ok "$1"; fi; }

NEWHOME=
mkhome() { mkdir -p -- "$SCRATCH/$1" || exit 1; NEWHOME="$SCRATCH/$1"; }
run_in() { # run_in <fake-HOME> <braind-home> [args...]
  local home="$1" bh="$2"; shift 2
  env -u BRAIND_HOME HOME="$home" "$INSTALL" --home "$bh" "$@" >"$bh.out" 2>&1; echo $?
}
REAL_PY="$(command -v python3)"
fail_rename_to() { # -> $STUBDIR python3 failing renames whose dst matches
  STUBDIR="$SCRATCH/stub-rename"; mkdir -p -- "$STUBDIR" || exit 1
  { printf '#!/bin/sh\nfor a in "$@"; do case "$a" in *"%s"*) exit 1 ;; esac; done\nexec "%s" "$@"\n' "$1" "$REAL_PY"
  } >"$STUBDIR/python3" && chmod +x "$STUBDIR/python3" || exit 1
}
mode_of() { stat -c %a -- "$1" 2>/dev/null || stat -f %Lp "$1"; }
digest_of() { sha256sum "$1" | cut -d' ' -f1; }

# === A. BRAIND.md content contract (bootstrap rev4, L1) =====================
[ -f "$SRC" ] && ok "BRAIND.md: docs/BRAIND.md exists" || bad "BRAIND.md: docs/BRAIND.md exists"
if [ -f "$SRC" ]; then
  lines="$(wc -l <"$SRC")"
  [ "$lines" -le 120 ] && ok "BRAIND.md: <=120 lines ($lines)" || bad "BRAIND.md: <=120 lines ($lines)"
  words="$(wc -w <"$SRC")"
  [ "$words" -le 1100 ] && ok "BRAIND.md: ~900tok budget ($words words)" || bad "BRAIND.md: ~900tok budget ($words words)"
  for v in think learn relearn forget discover attach detach plan state query delete; do
    has "BRAIND.md: verb $v named" "$v" "$SRC"
  done
  has "BRAIND.md: skills/braind pointer" "skills/braind" "$SRC"
  has "BRAIND.md: calibrated paragraph fingerprint" "one record per atomic claim a cold agent can act on" "$SRC"
  has "BRAIND.md: split-don't-bundle clause" "than bundle when two claims" "$SRC"
  has "BRAIND.md: persona ladder" "persona" "$SRC"
  has "BRAIND.md: KB at selection" "selection" "$SRC"
  has "BRAIND.md: claude PLUGIN label" "PLUGIN" "$SRC"
  has "BRAIND.md: .mcp.json cited" "clients/claude-code/.mcp.json" "$SRC"
  has "BRAIND.md: --name spelled" "--name" "$SRC"
  has "BRAIND.md: version stamp" "BRAIND.md v1" "$SRC"
  lacks "BRAIND.md: no \$BRAIND_HOME literal" '$BRAIND_HOME' "$SRC"
  lacks "BRAIND.md: no global server-name default claim" "server is named" "$SRC"
  SRC_DIGEST="$(digest_of "$SRC")"
  NEWSRC="$SCRATCH/new-braind.md"; { cat "$SRC"; echo "<!-- v2 -->"; } >"$NEWSRC"
fi

# === B. digest-safe copy mechanics ==========================================
[ -x "$INSTALL" ] && ok "installer: clients/braind-md/install.sh executable" || bad "installer: clients/braind-md/install.sh executable"
bash -n "$INSTALL" 2>/dev/null && ok "installer: bash -n clean" || bad "installer: bash -n clean"

mkhome fresh; H="$NEWHOME"; BH="$H/braindhome"
check "fresh: exit 0" "$(run_in "$H" "$BH")" 0
cmp -s "$BH/BRAIND.md" "$SRC" && ok "fresh: byte-identical copy" || bad "fresh: byte-identical copy"
check "fresh: marker holds source digest" "$(cat "$BH/.BRAIND.md.braind" 2>/dev/null)" "${SRC_DIGEST:-none}"
check "rerun: exit 0 (idempotent)" "$(run_in "$H" "$BH")" 0
[ ! -e "$BH/BRAIND.md.bak-braind" ] && ok "rerun: no backup on no-op" || bad "rerun: no backup on no-op"

# managed update: new source replaces old install without --replace
rc="$(env -u BRAIND_HOME HOME="$H" "$INSTALL" --home "$BH" --source "$NEWSRC" >"$BH.out" 2>&1; echo $?)"
check "managed update: exit 0 without --replace" "$rc" 0
cmp -s "$BH/BRAIND.md" "$NEWSRC" && ok "managed update: new bytes in place" || bad "managed update: new bytes in place"

# edited after install: refused, then --replace with once-only backup
echo "hand edit" >>"$BH/BRAIND.md"
check "edited: refused" "$(run_in "$H" "$BH")" 1
grep -qx "hand edit" <(tail -n1 "$BH/BRAIND.md") && ok "edited: bytes untouched on refusal" || bad "edited: bytes untouched on refusal"
check "edited --replace: exit 0" "$(run_in "$H" "$BH" --replace)" 0
cmp -s "$BH/BRAIND.md" "$SRC" && ok "edited --replace: source installed" || bad "edited --replace: source installed"
grep -qx "hand edit" <(tail -n1 "$BH/BRAIND.md.bak-braind") && ok "edited --replace: backup holds edited bytes" || bad "edited --replace: backup holds edited bytes"
echo "second edit" >>"$BH/BRAIND.md"
check "backup-once: second replace ok" "$(run_in "$H" "$BH" --replace)" 0
grep -qx "hand edit" <(tail -n1 "$BH/BRAIND.md.bak-braind") && ok "backup-once: first backup preserved" || bad "backup-once: first backup preserved"

# unmanaged foreign file (no marker): refused, then --replace + backup
mkhome unmanaged; H2="$NEWHOME"; BH2="$H2/braindhome"; mkdir -p "$BH2"; echo "my own philosophy" >"$BH2/BRAIND.md"
check "unmanaged: refused" "$(run_in "$H2" "$BH2")" 1
check "unmanaged: untouched" "$(cat "$BH2/BRAIND.md")" "my own philosophy"
check "unmanaged --replace: exit 0" "$(run_in "$H2" "$BH2" --replace)" 0
check "unmanaged --replace: backup" "$(cat "$BH2/BRAIND.md.bak-braind")" "my own philosophy"

# identical bytes without marker: adopted (marker written, no backup)
mkhome adopt; H3="$NEWHOME"; BH3="$H3/braindhome"; mkdir -p "$BH3"; cp "$SRC" "$BH3/BRAIND.md"
check "adopt: exit 0" "$(run_in "$H3" "$BH3")" 0
[ -f "$BH3/.BRAIND.md.braind" ] && ok "adopt: marker written" || bad "adopt: marker written"
[ ! -e "$BH3/BRAIND.md.bak-braind" ] && ok "adopt: no backup" || bad "adopt: no backup"

# symlink destinations: refused; --replace swaps the entry, target untouched
mkhome symdest; H4="$NEWHOME"; BH4="$H4/braindhome"; mkdir -p "$BH4"
echo "elsewhere" >"$H4/elsewhere.md"; ln -s "$H4/elsewhere.md" "$BH4/BRAIND.md"
check "symlink dest: refused" "$(run_in "$H4" "$BH4")" 1
check "symlink dest --replace: exit 0" "$(run_in "$H4" "$BH4" --replace)" 0
cmp -s "$BH4/BRAIND.md" "$SRC" && [ ! -L "$BH4/BRAIND.md" ] && ok "symlink dest --replace: regular file installed" || bad "symlink dest --replace: regular file installed"
check "symlink dest --replace: target untouched" "$(cat "$H4/elsewhere.md")" "elsewhere"
mkhome symdir; H5="$NEWHOME"; BH5="$H5/braindhome"; mkdir -p "$BH5" "$H5/somedir"
echo keepme >"$H5/somedir/BRAIND.md"; ln -s "$H5/somedir" "$BH5/BRAIND.md"
check "symlink-to-dir --replace: exit 0" "$(run_in "$H5" "$BH5" --replace)" 0
check "symlink-to-dir: directory child untouched" "$(cat "$H5/somedir/BRAIND.md")" "keepme"

# directory at dest / obstructed parent: refused even with --replace, no writes
mkhome dirdest; H6="$NEWHOME"; BH6="$H6/braindhome"; mkdir -p "$BH6/BRAIND.md"
check_ne "directory dest: refused even with --replace" "$(run_in "$H6" "$BH6" --replace)" 0
[ -d "$BH6/BRAIND.md" ] && ok "directory dest: still a directory" || bad "directory dest: still a directory"
mkhome obstructed; H7="$NEWHOME"; echo blocker >"$H7/blocker"
check_ne "obstructed parent: refused" "$(run_in "$H7" "$H7/blocker/sub")" 0

# marker aliases / malformed markers authorize nothing
mkhome markersym; H8="$NEWHOME"; BH8="$H8/braindhome"; run_in "$H8" "$BH8" >/dev/null
echo "victim" >"$H8/victim.md"; rm "$BH8/.BRAIND.md.braind"; ln -s "$H8/victim.md" "$BH8/.BRAIND.md.braind"
check_ne "marker symlink: install refused" "$(run_in "$H8" "$BH8")" 0
check "marker symlink: victim unchanged" "$(cat "$H8/victim.md")" "victim"
mkhome markerbad; H9="$NEWHOME"; BH9="$H9/braindhome"; run_in "$H9" "$BH9" >/dev/null
printf '%s\0\n\n' "${SRC_DIGEST:-x}" >"$BH9/.BRAIND.md.braind"
check_ne "malformed marker bytes: install refused" "$(run_in "$H9" "$BH9")" 0
check "malformed marker uninstall: exit 0, deletes nothing" "$(run_in "$H9" "$BH9" --uninstall)" 0
[ -f "$BH9/BRAIND.md" ] && ok "malformed marker uninstall: file kept" || bad "malformed marker uninstall: file kept"

# dry-run writes nothing; uninstall semantics
mkhome dry; H10="$NEWHOME"; BH10="$H10/braindhome"
check "dry-run: exit 0" "$(run_in "$H10" "$BH10" --dry-run)" 0
[ ! -e "$BH10" ] && ok "dry-run: braind home not created" || bad "dry-run: braind home not created"
run_in "$H10" "$BH10" >/dev/null
check "uninstall: exit 0" "$(run_in "$H10" "$BH10" --uninstall)" 0
[ ! -e "$BH10/BRAIND.md" ] && ok "uninstall: pristine file removed" || bad "uninstall: pristine file removed"
[ ! -e "$BH10/.BRAIND.md.braind" ] && ok "uninstall: marker retired" || bad "uninstall: marker retired"
run_in "$H10" "$BH10" >/dev/null; echo "user edit" >>"$BH10/BRAIND.md"
check "uninstall edited: exit 0" "$(run_in "$H10" "$BH10" --uninstall)" 0
[ -f "$BH10/BRAIND.md" ] && ok "uninstall edited: file kept" || bad "uninstall edited: file kept"
[ ! -e "$BH10/.BRAIND.md.braind" ] && ok "uninstall edited: marker still retired" || bad "uninstall edited: marker still retired"
mkhome unowned; H11="$NEWHOME"; BH11="$H11/braindhome"; mkdir -p "$BH11"; cp "$SRC" "$BH11/BRAIND.md"
check "uninstall unowned (no marker): exit 0" "$(run_in "$H11" "$BH11" --uninstall)" 0
[ -f "$BH11/BRAIND.md" ] && ok "uninstall unowned: file kept" || bad "uninstall unowned: file kept"

# publication failure rolls back dest + marker
mkhome rollback; H12="$NEWHOME"; BH12="$H12/braindhome"; run_in "$H12" "$BH12" >/dev/null
fail_rename_to ".BRAIND.md.braind"
rc="$(PATH="$STUBDIR:$PATH" env -u BRAIND_HOME HOME="$H12" "$INSTALL" --home "$BH12" --source "$NEWSRC" >"$BH12.out" 2>&1; echo $?)"
check_ne "marker rename failure: exit nonzero" "$rc" 0
cmp -s "$BH12/BRAIND.md" "$SRC" && ok "marker rename failure: old bytes restored" || bad "marker rename failure: old bytes restored"
check "marker rename failure: old marker restored" "$(cat "$BH12/.BRAIND.md.braind")" "${SRC_DIGEST:-none}"

# backup preserves a restrictive mode
mkhome bakmode; H13="$NEWHOME"; BH13="$H13/braindhome"; mkdir -p "$BH13"
echo private >"$BH13/BRAIND.md"; chmod 600 "$BH13/BRAIND.md"
check "0600 --replace: exit 0" "$(run_in "$H13" "$BH13" --replace)" 0
check "backup mode: 0600 stays 600" "$(mode_of "$BH13/BRAIND.md.bak-braind")" "600"

# === C. L0 home-pointer hint =================================================
HINT_OUT="$SCRATCH/hint.out"
env -u BRAIND_HOME HOME="$SCRATCH/hinthome" "$INSTALL" --home "$SCRATCH/hinthome/braindhome" --print-hint >"$HINT_OUT" 2>&1
check "hint: exit 0" "$?" 0
has "hint: resolved absolute BRAIND.md path" "$SCRATCH/hinthome/braindhome/BRAIND.md" "$HINT_OUT"
lacks "hint: no BRAIND_HOME literal" "BRAIND_HOME" "$HINT_OUT"
lacks "hint: no server-name example" "brains" "$HINT_OUT"
has "hint: as-registered wording" "as registered" "$HINT_OUT"
hint_lines="$(wc -l <"$HINT_OUT")"
[ "$hint_lines" -le 10 ] && ok "hint: <=10 lines ($hint_lines)" || bad "hint: <=10 lines ($hint_lines)"
[ ! -e "$SCRATCH/hinthome" ] && ok "hint: --print-hint writes nothing" || bad "hint: --print-hint writes nothing"

# === D. child install never touches the shared AGENTS layout =================
mkhome sentinel; H14="$NEWHOME"; BH14="$H14/braindhome"
HOME="$H14" "$AGENTS_INSTALL" >"$H14.agents.out" 2>&1
check "sentinel: agents pre-install exit 0" "$?" 0
before="$(digest_of "$H14/.agents/AGENTS.md");$(readlink "$H14/.claude/CLAUDE.md");$(readlink "$H14/.codex/AGENTS.md");$(readlink "$H14/.gemini/config/AGENTS.md")"
check "sentinel: braind-md install exit 0" "$(run_in "$H14" "$BH14")" 0
after="$(digest_of "$H14/.agents/AGENTS.md");$(readlink "$H14/.claude/CLAUDE.md");$(readlink "$H14/.codex/AGENTS.md");$(readlink "$H14/.gemini/config/AGENTS.md")"
check "sentinel: AGENTS.md + symlinks byte-unchanged" "$after" "$before"

# === E. root install: isolated scratch proof, recording muse stub ============
mkhome rootrun; RH="$NEWHOME"; RBH="$RH/braindhome"; RPREFIX="$RH/prefix"
HOME="$RH" "$AGENTS_INSTALL" >/dev/null 2>&1
agents_before="$(digest_of "$RH/.agents/AGENTS.md")"
RSTUB="$SCRATCH/rootstub"; mkdir -p "$RSTUB"
MUSE_LOG="$SCRATCH/muse.log"; CARGO_LOG="$SCRATCH/cargo.log"; CTL_LOG="$SCRATCH/systemctl.log"
cat >"$RSTUB/muse" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$MUSE_LOG"
case "\$*" in *"mcp list"*) echo '{"servers":[]}' ;; esac
exit 0
EOF
cat >"$RSTUB/cargo" <<EOF
#!/bin/sh
printf '%s\n' "\$*" >>"$CARGO_LOG"
prev=; for a in "\$@"; do
  if [ "\$prev" = --manifest-path ]; then
    d="\$(dirname "\$a")/target/release"; mkdir -p "\$d" || exit 1
    if [ ! -e "\$d/braind" ]; then : >"$DUMMY_BIN"; printf '#!/bin/sh\nexit 0\n' >"\$d/braind"; chmod +x "\$d/braind"; fi
  fi; prev="\$a"
done
exit 0
EOF
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s"\nexit 1\n' "$CTL_LOG" >"$RSTUB/systemctl"
printf '#!/bin/sh\nexit 0\n' >"$RSTUB/ss"
for cli in claude codex agy pi; do
  printf '#!/bin/sh\nexit 0\n' >"$RSTUB/$cli"
done
chmod +x "$RSTUB/muse" "$RSTUB/cargo" "$RSTUB/systemctl" "$RSTUB/ss" "$RSTUB/claude" "$RSTUB/codex" "$RSTUB/agy" "$RSTUB/pi"
SENTINEL_CODEX="$SCRATCH/sentinel-codex"; mkdir -p "$SENTINEL_CODEX"
printf '[mcp_servers.sentinel]\ncommand = "/keep/me"\n' >"$SENTINEL_CODEX/config.toml"
sentinel_before="$(digest_of "$SENTINEL_CODEX/config.toml")"
rc="$(PATH="$RSTUB:$PATH" env -u BRAIND_HOME CODEX_HOME="$SENTINEL_CODEX" HOME="$RH" "$ROOT_INSTALL" \
  --home "$RBH" --prefix "$RPREFIX" --port 28999 >"$RH.root.out" 2>&1; echo $?)"
check "root: scratch run exit 0" "$rc" 0
check "root: sentinel CODEX_HOME untouched" "$(digest_of "$SENTINEL_CODEX/config.toml")" "$sentinel_before"
cmp -s "$RBH/BRAIND.md" "$SRC" && ok "root: BRAIND.md installed byte-identical" || bad "root: BRAIND.md installed byte-identical"
check "root: marker holds source digest" "$(cat "$RBH/.BRAIND.md.braind" 2>/dev/null)" "${SRC_DIGEST:-none}"
has "root: hint prints resolved BRAIND.md path" "$RBH/BRAIND.md" "$RH.root.out"
check "root: pre-installed AGENTS bytes unchanged" "$(digest_of "$RH/.agents/AGENTS.md")" "$agents_before"
[ -f "$RH/.config/systemd/user/braind.service" ] && ok "root: unit written under scratch HOME only" || bad "root: unit written under scratch HOME only"
grep -qx "mcp add brains --user -e BRAIND_HOME=$RBH -- $RPREFIX/bin/braind connect" "$MUSE_LOG" \
  && ok "root: muse stub recorded exact brains registration args" || bad "root: muse stub recorded exact brains registration args"
has "root: cargo stub (not real build) recorded" "build --release" "$CARGO_LOG"
root2_out="$SCRATCH/root2.out"
rc="$(PATH="$RSTUB:$PATH" env -u BRAIND_HOME HOME="$RH" "$ROOT_INSTALL" \
  --home "$RBH" --prefix "$RPREFIX" --port 28999 --dry-run >"$root2_out" 2>&1; echo $?)"
check "root: dry-run exit 0" "$rc" 0
has "root: dry-run plans BRAIND.md" "BRAIND.md" "$root2_out"

echo "pass=$PASS fail=$FAIL"
[ "$FAIL" = 0 ]
