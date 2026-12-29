#!/usr/bin/env bash
# Scratch-HOME proofs for clients/agents/install.sh (and the harness
# detection of clients/review/install.sh). Never touches the real HOME:
# one checked scratch root is allocated before any fixture command and
# every home, log, stub and temporary source lives beneath it; the root
# is removed on exit. A failed allocation exits before the installer or
# any fixture path is touched.
#   clients/agents/test_install.sh
set -uo pipefail
unset BRAIND_HOME CODEX_HOME AGY_CONFIG_DIR AGY_SKILLS_DIR XDG_CONFIG_HOME BRAIND_GRPC_URL PI_CODING_AGENT_DIR CARGO_TARGET_DIR

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL="$ROOT/install.sh"
REVIEW="$ROOT/../review/install.sh"
SRC="$ROOT/../../AGENTS.md"

# --- the one checked scratch allocation, before anything else --------------
SCRATCH="$(mktemp -d)" || { echo "test: cannot allocate scratch root" >&2; exit 1; }
case "$SCRATCH" in /*) ;; *) echo "test: scratch root not absolute: $SCRATCH" >&2; exit 1 ;; esac
[ -d "$SCRATCH" ] || { echo "test: scratch root missing: $SCRATCH" >&2; exit 1; }
trap 'rm -rf -- "$SCRATCH"' EXIT

PASS=0 FAIL=0
ok()   { PASS=$((PASS+1)); echo "ok   - $1"; }
bad()  { FAIL=$((FAIL+1)); echo "FAIL - $1" >&2; }
check(){ if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got [$2] want [$3])"; fi; }
check_ne(){ if [ "$2" != "$3" ]; then ok "$1"; else bad "$1 (got [$2], wanted anything else)"; fi; }

NEWHOME=
mkhome() { # mkhome <name> -> $NEWHOME under the scratch root
  mkdir -p -- "$SCRATCH/$1" || { echo "test: cannot create home $1" >&2; exit 1; }
  NEWHOME="$SCRATCH/$1"
}
run_in() { # run_in <home> [args...] -> echoes exit code, output to $home.out
  local home="$1"; shift
  HOME="$home" "$INSTALL" "$@" >"$home.out" 2>&1; echo $?
}
run_stubbed() { # run_stubbed <home> <stubdir> [args...]
  local home="$1" stub="$2"; shift 2
  PATH="$stub:$PATH" HOME="$home" "$INSTALL" "$@" >"$home.out" 2>&1; echo $?
}
fail_stub() { # fail_stub <command> -> $STUBDIR with that command exiting 1
  STUBDIR="$SCRATCH/stub-$1"
  mkdir -p -- "$STUBDIR" || exit 1
  printf '#!/bin/sh\nexit 1\n' >"$STUBDIR/$1" && chmod +x "$STUBDIR/$1" || exit 1
}
REAL_PY="$(command -v python3)"
BASH_BIN="$(command -v bash)"
fail_rename_to() { # fail_rename_to <dst-substring> -> $STUBDIR python3 failing that rename
  STUBDIR="$SCRATCH/stub-rename"
  mkdir -p -- "$STUBDIR" || exit 1
  { printf '#!/bin/sh\nfor a in "$@"; do case "$a" in *"%s"*) exit 1 ;; esac; done\nexec "%s" "$@"\n' "$1" "$REAL_PY"
  } >"$STUBDIR/python3" && chmod +x "$STUBDIR/python3" || exit 1
}
term_after_stable_rename() { # -> $STUBDIR python3: stable rename lands, then TERM the installer (once)
  STUBDIR="$SCRATCH/stub-term"; mkdir -p -- "$STUBDIR" || exit 1
  { printf '#!/bin/sh\ncase "$*" in *"os.rename"*) ;; *) exec "%s" "$@" ;; esac\n' "$REAL_PY"
    printf 'for a in "$@"; do dest="$a"; done\n'
    printf 'case "$dest" in */.agents/AGENTS.md) if [ ! -e "%s/fired" ]; then "%s" "$@" || exit 1; : >"%s/fired"; kill -TERM "$PPID" || exit 1; exit 0; fi ;;\nesac\nexec "%s" "$@"\n' "$STUBDIR" "$REAL_PY" "$STUBDIR" "$REAL_PY"
  } >"$STUBDIR/python3" && chmod +x "$STUBDIR/python3" || exit 1
}
pause_before_marker() { # -> $STUBDIR python3 pausing before the marker rename until $STUBDIR/release
  STUBDIR="$SCRATCH/stub-pause"; mkdir -p -- "$STUBDIR" || exit 1
  { printf '#!/bin/sh\ncase "$*" in *"os.rename"*) ;; *) exec "%s" "$@" ;; esac\n' "$REAL_PY"
    printf 'for a in "$@"; do dest="$a"; done\n'
    printf 'case "$dest" in */.agents/.AGENTS.md.braind-agents) if [ ! -e "%s/paused" ]; then : >"%s/paused"; i=0; while [ ! -e "%s/release" ] && [ "$i" -lt 400 ]; do i=$((i+1)); sleep 0.05; done; fi ;;\nesac\nexec "%s" "$@"\n' "$STUBDIR" "$STUBDIR" "$STUBDIR" "$REAL_PY"
  } >"$STUBDIR/python3" && chmod +x "$STUBDIR/python3" || exit 1
}
REAL_RM="$(command -v rm)"
term_on_postcommit_rm() { # term_on_postcommit_rm <home> <new-digest> -> $STUBDIR rm TERMing installer on first post-commit replica removal
  STUBDIR="$SCRATCH/stub-rmterm"; mkdir -p -- "$STUBDIR" || exit 1
  { printf '#!/bin/sh\nfor a in "$@"; do case "$a" in *.braind-rollback-*) if [ ! -e "%s/fired" ] && grep -qx "%s" "%s/.agents/.AGENTS.md.braind-agents" 2>/dev/null; then : >"%s/fired"; kill -TERM "$PPID" 2>/dev/null; fi ;; esac; done\nexec "%s" "$@"\n' "$STUBDIR" "$2" "$1" "$STUBDIR" "$REAL_RM"
  } >"$STUBDIR/rm" && chmod +x "$STUBDIR/rm" || exit 1
}
restricted_path() { # restricted_path <name> <cmd...> -> $RPDIR symlinking ONLY those commands
  local name="$1"; shift
  RPDIR="$SCRATCH/rp-$name"; mkdir -p -- "$RPDIR" || exit 1
  local c; for c in "$@"; do ln -s "$(command -v "$c")" "$RPDIR/$c" || exit 1; done
}
mode_of() { stat -c %a -- "$1" 2>/dev/null || stat -f %Lp "$1"; }
links_ok() { # links_ok <home> -> 0 iff all four links point at the stable file
  local home="$1" stable="$1/.agents/AGENTS.md" p
  for p in ".claude/CLAUDE.md" ".codex/AGENTS.md" ".gemini/config/AGENTS.md" ".pi/agent/AGENTS.md"; do
    [ -L "$home/$p" ] && [ "$(readlink "$home/$p")" = "$stable" ] || return 1
  done
}
SRC_DIGEST="$(sha256sum "$SRC" | cut -d' ' -f1)"
NEWSRC="$SCRATCH/new-source.md"; { cat "$SRC"; echo "<!-- v2 -->"; } >"$NEWSRC"

# --- scratch allocation failure exits before any fixture runs ----------------
if [ -z "${BRAIND_AGENTS_TEST_NESTED:-}" ]; then
  fail_stub mktemp
  nested_out="$(BRAIND_AGENTS_TEST_NESTED=1 PATH="$STUBDIR:$PATH" bash "$ROOT/test_install.sh" 2>&1)"
  nested_rc=$?
  check_ne "scratch alloc failure: suite exits nonzero" "$nested_rc" 0
  case "$nested_out" in *"ok   -"*) bad "scratch alloc failure: no fixture ran" ;;
    *) ok "scratch alloc failure: no fixture ran" ;; esac
fi

# A redirected profile owns its own link, including when Pi expands ~/.
for kind in absolute tilde; do
  mkhome "redirect-$kind"; RH="$NEWHOME"
  mkdir -p "$RH/.pi/agent"
  printf '%s\n' sentinel >"$RH/.pi/agent/AGENTS.md"
  active="$RH/alternate pi"
  redirect="$active"
  [ "$kind" = tilde ] && redirect='~/alternate pi'
  check "pi $kind install" "$(PI_CODING_AGENT_DIR="$redirect" run_in "$RH")" 0
  check "pi $kind active link" "$(readlink "$active/AGENTS.md")" "$RH/.agents/AGENTS.md"
  check "pi $kind default preserved" "$(cat "$RH/.pi/agent/AGENTS.md")" sentinel
  check "pi $kind uninstall" "$(PI_CODING_AGENT_DIR="$redirect" run_in "$RH" --uninstall)" 0
  [ ! -L "$active/AGENTS.md" ] && ok "pi $kind removed link" || bad "pi $kind removed link"
  check "pi $kind default still preserved" "$(cat "$RH/.pi/agent/AGENTS.md")" sentinel
done

# Ownership follows the installed profiles across a switch, even if an
# unregistered profile already has a matching link at uninstall time.
mkhome pi-switch; RH="$NEWHOME"
for profile in "first pi" second second; do
  check "pi switched to $profile" "$(PI_CODING_AGENT_DIR="$RH/$profile" run_in "$RH")" 0
done
mkdir -p "$RH/third"
ln -s "$RH/.agents/AGENTS.md" "$RH/third/AGENTS.md"
check "pi uninstall from unregistered profile" "$(PI_CODING_AGENT_DIR="$RH/third" run_in "$RH" --uninstall)" 0
[ ! -L "$RH/first pi/AGENTS.md" ] && [ ! -L "$RH/second/AGENTS.md" ] \
  && ok "pi switched profiles cleaned" || bad "pi switched profiles cleaned"
[ -L "$RH/third/AGENTS.md" ] && ok "pi third profile untouched" || bad "pi third profile untouched"
[ ! -e "$RH/.agents/AGENTS.md" ] && ok "pi switched stable removed" || bad "pi switched stable removed"

for upgrade in yes no; do
  mkhome "pi-legacy-$upgrade"; RH="$NEWHOME"
  check "pi legacy install" "$(run_in "$RH")" 0
  printf '%s' "$SRC_DIGEST" >"$RH/.agents/.AGENTS.md.braind-agents"
  if [ "$upgrade" = yes ]; then
    check "pi legacy switch" "$(PI_CODING_AGENT_DIR="$RH/next" run_in "$RH")" 0
  fi
  check "pi legacy uninstall" "$(PI_CODING_AGENT_DIR="$RH/other" run_in "$RH" --uninstall)" 0
  [ ! -L "$RH/.pi/agent/AGENTS.md" ] && [ ! -L "$RH/next/AGENTS.md" ] \
    && ok "pi legacy links removed" || bad "pi legacy links removed"
done

# The legacy marker names the lexical default. A symlinked directory and
# its physical spelling still own one entry. Distinct links to the same
# stable file remain separate entries.
for format in legacy aliases; do
  mkhome "pi-alias-$format"; RH="$NEWHOME"
  mkdir -p "$RH/.pi" "$RH/physical"
  ln -s "$RH/physical" "$RH/.pi/agent"
  check "pi symlinked default install" "$(run_in "$RH")" 0
  marker="$RH/.agents/.AGENTS.md.braind-agents"
  printf '%s\n' "$SRC_DIGEST" >"$marker"
  if [ "$format" = legacy ]; then
    check "pi legacy symlink upgrade" "$(run_in "$RH")" 0
    check "pi legacy records physical entry once" "$(grep -c '^pi-v1=' "$marker")" 1
    check "pi legacy new distinct profile" "$(PI_CODING_AGENT_DIR="$RH/second" run_in "$RH")" 0
    check "pi legacy two distinct entries" "$(grep -c '^pi-v1=' "$marker")" 2
  else
    printf 'pi-v1=%s/AGENTS.md\n' "$RH/.pi/agent" "$RH/physical" >>"$marker"
  fi
  check "pi $format symlink uninstall" "$(PI_CODING_AGENT_DIR="$RH/third" run_in "$RH" --uninstall)" 0
  [ ! -L "$RH/physical/AGENTS.md" ] && [ ! -L "$RH/second/AGENTS.md" ] && [ ! -e "$marker" ] \
    && ok "pi $format inventory retired" || bad "pi $format inventory retired"
done

# Refuse to commit an inventory conflicting with a fixed harness, even
# when a different Pi profile is active.
mkhome pi-stale-collision; RH="$NEWHOME"
check "pi inventory original" "$(PI_CODING_AGENT_DIR="$RH/first" run_in "$RH")" 0
rm "$RH/first/AGENTS.md"; rmdir "$RH/first"; ln -s "$RH/.codex" "$RH/first"
check_ne "pi old profile aliases fixed harness" "$(PI_CODING_AGENT_DIR="$RH/next" run_in "$RH")" 0
[ ! -e "$RH/next" ] && ok "pi refused before publishing" || bad "pi refused before publishing"

mkhome pi-rollback; RH="$NEWHOME"
check "pi first profile install" "$(PI_CODING_AGENT_DIR="$RH/first" run_in "$RH")" 0
cp "$RH/.agents/.AGENTS.md.braind-agents" "$RH/inventory"
fail_rename_to ".AGENTS.md.braind-agents"
check_ne "pi profile publication fails" "$(PI_CODING_AGENT_DIR="$RH/new" run_stubbed "$RH" "$STUBDIR")" 0
cmp -s "$RH/inventory" "$RH/.agents/.AGENTS.md.braind-agents" && [ ! -L "$RH/new/AGENTS.md" ] \
  && ok "pi profile rollback" || bad "pi profile rollback"
printf 'pi-v1=relative/AGENTS.md\n' >>"$RH/.agents/.AGENTS.md.braind-agents"
check "pi corrupt inventory uninstall" "$(run_in "$RH" --uninstall)" 0
[ -f "$RH/.agents/AGENTS.md" ] && [ -L "$RH/first/AGENTS.md" ] \
  && ok "pi corrupt inventory kept" || bad "pi corrupt inventory kept"

# --- fresh install + idempotent rerun ---------------------------------------
mkhome fresh; H="$NEWHOME"
check "fresh: exit 0" "$(run_in "$H")" 0
cmp -s "$H/.agents/AGENTS.md" "$SRC" && ok "fresh: stable byte-identical" || bad "fresh: stable byte-identical"
links_ok "$H" && ok "fresh: four symlinks" || bad "fresh: four symlinks"
[ -f "$H/.agents/.AGENTS.md.braind-agents" ] && ok "fresh: marker written" || bad "fresh: marker written"
check "fresh: marker holds the source digest" "$(cat "$H/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
check "rerun: exit 0" "$(run_in "$H")" 0
cmp -s "$H/.agents/AGENTS.md" "$SRC" && ok "rerun: stable unchanged" || bad "rerun: stable unchanged"
[ ! -e "$H/.agents/AGENTS.md.bak-braind" ] && ok "rerun: no backup on no-op" || bad "rerun: no backup on no-op"

# --- existing correct layout is adopted --------------------------------------
mkhome adopt; H2="$NEWHOME"; mkdir -p "$H2/.agents" "$H2/.claude" "$H2/.codex" "$H2/.gemini/config" "$H2/.pi/agent"
cp "$SRC" "$H2/.agents/AGENTS.md"
for p in ".claude/CLAUDE.md" ".codex/AGENTS.md" ".gemini/config/AGENTS.md" ".pi/agent/AGENTS.md"; do ln -s "$H2/.agents/AGENTS.md" "$H2/$p"; done
check "adopt: exit 0 without marker" "$(run_in "$H2")" 0
links_ok "$H2" && ok "adopt: links kept" || bad "adopt: links kept"
[ -f "$H2/.agents/.AGENTS.md.braind-agents" ] && ok "adopt: adoption recorded in marker" || bad "adopt: adoption recorded in marker"

# --- edited unmanaged stable: refused, then --replace + backup ---------------
mkhome unmanaged; H3="$NEWHOME"; mkdir -p "$H3/.agents"; echo "my own instructions" >"$H3/.agents/AGENTS.md"
rc="$(run_in "$H3")"; check "unmanaged: refused" "$rc" 1
check "unmanaged: file untouched" "$(cat "$H3/.agents/AGENTS.md")" "my own instructions"
rc="$(run_in "$H3" --replace)"; check "unmanaged --replace: exit 0" "$rc" 0
cmp -s "$H3/.agents/AGENTS.md" "$SRC" && ok "unmanaged --replace: installed" || bad "unmanaged --replace: installed"
check "unmanaged --replace: backup holds old bytes" "$(cat "$H3/.agents/AGENTS.md.bak-braind")" "my own instructions"

# --- backup once: a second replace never overwrites the first backup ---------
echo "second foreign edit" >"$H3/.agents/AGENTS.md"   # diverge from marker
rc="$(run_in "$H3")"; check "edited-after-install: refused" "$rc" 1
rc="$(run_in "$H3" --replace)"; check "backup-once: second replace ok" "$rc" 0
check "backup-once: first backup preserved" "$(cat "$H3/.agents/AGENTS.md.bak-braind")" "my own instructions"

# --- wrong-target symlink + regular file at a link path -----------------------
mkhome links; H4="$NEWHOME"; mkdir -p "$H4/.codex" "$H4/.claude"
echo other >"$H4/other.md"; ln -s "$H4/other.md" "$H4/.codex/AGENTS.md"
rc="$(run_in "$H4")"; check "wrong symlink: refused" "$rc" 1
[ ! -e "$H4/.agents/AGENTS.md" ] && ok "wrong symlink: preflight wrote nothing" || bad "wrong symlink: preflight wrote nothing"
rc="$(run_in "$H4" --replace)"; check "wrong symlink --replace: exit 0" "$rc" 0
links_ok "$H4" && ok "wrong symlink --replace: repointed" || bad "wrong symlink --replace: repointed"
check "wrong symlink --replace: target file untouched" "$(cat "$H4/other.md")" "other"
rm "$H4/.claude/CLAUDE.md"; echo "claude local" >"$H4/.claude/CLAUDE.md"
rc="$(run_in "$H4")"; check "regular file at link: refused" "$rc" 1
rc="$(run_in "$H4" --replace)"; check "regular file --replace: exit 0" "$rc" 0
check "regular file --replace: backed up" "$(cat "$H4/.claude/CLAUDE.md.bak-braind")" "claude local"
links_ok "$H4" && ok "regular file --replace: linked" || bad "regular file --replace: linked"

# --- dry-run writes nothing -----------------------------------------------------
mkhome dry; H5="$NEWHOME"
rc="$(run_in "$H5" --dry-run)"; check "dry-run: exit 0" "$rc" 0
[ -z "$(find "$H5" -mindepth 1 -print -quit)" ] && ok "dry-run: home still empty" || bad "dry-run: home still empty"

# --- uninstall: owned links + pristine stable go; edited stable stays ---------
mkhome uninstall; H6="$NEWHOME"; run_in "$H6" >/dev/null
echo foreign >"$H6/foreign.md"; rm "$H6/.codex/AGENTS.md"; ln -s "$H6/foreign.md" "$H6/.codex/AGENTS.md"
rc="$(run_in "$H6" --uninstall --dry-run)"; check "uninstall dry-run: exit 0" "$rc" 0
links_ok "$H6" || ok "uninstall dry-run: foreign link counts as not-ours"
[ -L "$H6/.claude/CLAUDE.md" ] && ok "uninstall dry-run: nothing removed" || bad "uninstall dry-run: nothing removed"
rc="$(run_in "$H6" --uninstall)"; check "uninstall: exit 0" "$rc" 0
[ ! -e "$H6/.claude/CLAUDE.md" ] && [ ! -L "$H6/.claude/CLAUDE.md" ] && ok "uninstall: owned link removed" || bad "uninstall: owned link removed"
[ -L "$H6/.codex/AGENTS.md" ] && ok "uninstall: foreign link kept" || bad "uninstall: foreign link kept"
[ ! -e "$H6/.agents/AGENTS.md" ] && ok "uninstall: pristine stable removed" || bad "uninstall: pristine stable removed"
mkhome uninstall-edited; H7="$NEWHOME"; run_in "$H7" >/dev/null; echo "user edit" >>"$H7/.agents/AGENTS.md"
rc="$(run_in "$H7" --uninstall)"; check "uninstall edited: exit 0" "$rc" 0
[ -f "$H7/.agents/AGENTS.md" ] && ok "uninstall edited: stable kept" || bad "uninstall edited: stable kept"
[ ! -L "$H7/.claude/CLAUDE.md" ] && ok "uninstall edited: links still removed" || bad "uninstall edited: links still removed"
[ ! -e "$H7/.agents/.AGENTS.md.braind-agents" ] && ok "uninstall edited: marker retired" || bad "uninstall edited: marker retired"
ln -s "$H7/.agents/AGENTS.md" "$H7/.claude/CLAUDE.md"
rc="$(run_in "$H7" --uninstall)"; check "second uninstall after recreate: exit 0" "$rc" 0
[ -L "$H7/.claude/CLAUDE.md" ] && ok "second uninstall: recreated link kept (marker retired)" || bad "second uninstall: recreated link kept (marker retired)"

# --- managed update: a new source replaces an old install without --replace ---
mkhome update; H8="$NEWHOME"; run_in "$H8" >/dev/null
rc="$(HOME="$H8" "$INSTALL" --source "$NEWSRC" >"$H8.out" 2>&1; echo $?)"
check "managed update: exit 0 without --replace" "$rc" 0
cmp -s "$H8/.agents/AGENTS.md" "$NEWSRC" && ok "managed update: new bytes in place" || bad "managed update: new bytes in place"

# --- staged stable replace: mktemp/cp/chmod/mv failure keeps old file+marker --
setup_managed() { # setup_managed <name> -> $NEWHOME installed, backup present
  mkhome "$1"; run_in "$NEWHOME" >/dev/null
  cp "$NEWHOME/.agents/AGENTS.md" "$NEWHOME/.agents/AGENTS.md.bak-braind"
}
for cmd in mktemp cp chmod python3; do
  setup_managed "fail-$cmd"; FH="$NEWHOME"; fail_stub "$cmd"
  rc="$(run_stubbed "$FH" "$STUBDIR" --source "$NEWSRC")"
  check_ne "stable $cmd failure: exit nonzero" "$rc" 0
  cmp -s "$FH/.agents/AGENTS.md" "$SRC" && ok "stable $cmd failure: old stable survives" || bad "stable $cmd failure: old stable survives"
  check "stable $cmd failure: old marker survives" "$(cat "$FH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
  [ -z "$(find "$FH/.agents" -name '.AGENTS.md.braind-*' ! -name '.AGENTS.md.braind-agents' -print -quit)" ] \
    && ok "stable $cmd failure: no staged temp left" || bad "stable $cmd failure: no staged temp left"
done

# --- late link failure reports failure, not success -----------------------------
mkhome late-link; LH="$NEWHOME"; fail_stub ln
rc="$(run_stubbed "$LH" "$STUBDIR")"; check_ne "link ln failure: exit nonzero" "$rc" 0
[ ! -e "$LH/.agents/AGENTS.md" ] && [ ! -e "$LH/.agents/.AGENTS.md.braind-agents" ] \
  && ok "link ln failure: no stable or ownership committed" || bad "link ln failure: no stable or ownership committed"
rc="$(run_in "$LH")"; check "link ln failure: retry succeeds" "$rc" 0
links_ok "$LH" && ok "link ln failure: retry links in place" || bad "link ln failure: retry links in place"

# --- uninstall before adoption: pre-existing correct links are NOT owned ------
mkhome preexisting; PH="$NEWHOME"; mkdir -p "$PH/.agents" "$PH/.claude" "$PH/.codex" "$PH/.gemini/config" "$PH/.pi/agent"
cp "$SRC" "$PH/.agents/AGENTS.md"
ln -s "$PH//.agents/./AGENTS.md" "$PH/.claude/CLAUDE.md"
ln -s "../.agents/AGENTS.md" "$PH/.codex/AGENTS.md"
ln -s "../../.agents/AGENTS.md" "$PH/.gemini/config/AGENTS.md"
ln -s "../../.agents/AGENTS.md" "$PH/.pi/agent/AGENTS.md"
rc="$(run_in "$PH" --uninstall)"; check "pre-adoption uninstall: exit 0" "$rc" 0
[ -L "$PH/.claude/CLAUDE.md" ] && [ -L "$PH/.codex/AGENTS.md" ] && [ -L "$PH/.gemini/config/AGENTS.md" ] && [ -L "$PH/.pi/agent/AGENTS.md" ] \
  && ok "pre-adoption uninstall: all links kept" || bad "pre-adoption uninstall: all links kept"
[ -f "$PH/.agents/AGENTS.md" ] && ok "pre-adoption uninstall: stable kept" || bad "pre-adoption uninstall: stable kept"
# Equivalent spellings (relative, //, ./) resolve to the stable file: adopted
# without --replace, link texts left as they were.
rc="$(run_in "$PH")"; check "equivalent-spelling links: adopted without --replace" "$rc" 0
check "equivalent-spelling links: relative text kept" "$(readlink "$PH/.codex/AGENTS.md")" "../.agents/AGENTS.md"
[ -f "$PH/.agents/.AGENTS.md.braind-agents" ] && ok "equivalent-spelling links: adoption recorded" || bad "equivalent-spelling links: adoption recorded"
rc="$(run_in "$PH" --uninstall)"; check "post-adoption uninstall: exit 0" "$rc" 0
[ ! -L "$PH/.claude/CLAUDE.md" ] && [ ! -L "$PH/.codex/AGENTS.md" ] && [ ! -L "$PH/.gemini/config/AGENTS.md" ] && [ ! -L "$PH/.pi/agent/AGENTS.md" ] \
  && ok "post-adoption uninstall: resolved links removed" || bad "post-adoption uninstall: resolved links removed"
[ ! -e "$PH/.agents/AGENTS.md" ] && ok "post-adoption uninstall: stable removed" || bad "post-adoption uninstall: stable removed"

# --- marker aliases never truncate another file; bad markers authorize nothing
mkhome marker-symlink; MH="$NEWHOME"; run_in "$MH" >/dev/null
echo "victim bytes" >"$MH/victim.md"; rm "$MH/.agents/.AGENTS.md.braind-agents"
ln -s "$MH/victim.md" "$MH/.agents/.AGENTS.md.braind-agents"
rc="$(run_in "$MH" --source "$NEWSRC")"; check_ne "marker symlink: install refused" "$rc" 0
check "marker symlink: victim unchanged" "$(cat "$MH/victim.md")" "victim bytes"
cmp -s "$MH/.agents/AGENTS.md" "$SRC" && ok "marker symlink: stable unchanged" || bad "marker symlink: stable unchanged"

mkhome marker-hardlink; MH2="$NEWHOME"; run_in "$MH2" >/dev/null
cp "$MH2/.agents/.AGENTS.md.braind-agents" "$MH2/other-name"
rm "$MH2/.agents/.AGENTS.md.braind-agents"; ln "$MH2/other-name" "$MH2/.agents/.AGENTS.md.braind-agents"
rc="$(run_in "$MH2" --source "$NEWSRC")"; check_ne "marker hardlink: install refused" "$rc" 0
check "marker hardlink: other name unchanged" "$(cat "$MH2/other-name")" "$SRC_DIGEST"
cmp -s "$MH2/.agents/AGENTS.md" "$SRC" && ok "marker hardlink: stable unchanged" || bad "marker hardlink: stable unchanged"

mkhome marker-empty; MH3="$NEWHOME"; run_in "$MH3" >/dev/null
: >"$MH3/.agents/.AGENTS.md.braind-agents"
rc="$(run_in "$MH3" --uninstall)"; check "empty marker uninstall: exit 0" "$rc" 0
[ -f "$MH3/.agents/AGENTS.md" ] && ok "empty marker uninstall: stable kept" || bad "empty marker uninstall: stable kept"
[ -L "$MH3/.claude/CLAUDE.md" ] && ok "empty marker uninstall: links kept (not owned)" || bad "empty marker uninstall: links kept (not owned)"

mkhome hash-fail; HH="$NEWHOME"; run_in "$HH" >/dev/null; fail_stub sha256sum
run_stubbed "$HH" "$STUBDIR" --uninstall >/dev/null
[ -f "$HH/.agents/AGENTS.md" ] && ok "hash failure uninstall: stable NOT deleted" || bad "hash failure uninstall: stable NOT deleted"
[ -f "$HH/.agents/.AGENTS.md.braind-agents" ] && ok "hash failure uninstall: marker kept" || bad "hash failure uninstall: marker kept"
links_ok "$HH" && ok "hash failure uninstall: every link survives" || bad "hash failure uninstall: every link survives"

# --- destination types + parent paths are preflighted before any write -------
mkhome dir-at-link; DH="$NEWHOME"; mkdir -p "$DH/.codex/AGENTS.md"
echo sentinel >"$DH/.codex/AGENTS.md/AGENTS.md"
rc="$(run_in "$DH" --replace)"; check_ne "directory at link path: refused even with --replace" "$rc" 0
check "directory at link path: child untouched" "$(cat "$DH/.codex/AGENTS.md/AGENTS.md")" "sentinel"
[ -d "$DH/.codex/AGENTS.md" ] && ok "directory at link path: still a directory" || bad "directory at link path: still a directory"
[ ! -e "$DH/.agents/AGENTS.md" ] && ok "directory at link path: preflight wrote nothing" || bad "directory at link path: preflight wrote nothing"

mkhome obstructed-parent; OH="$NEWHOME"; mkdir -p "$OH/.gemini"; echo blocker >"$OH/.gemini/config"
rc="$(run_in "$OH")"; check_ne "obstructed final parent: refused" "$rc" 0
[ ! -e "$OH/.agents/AGENTS.md" ] && [ ! -e "$OH/.claude" ] \
  && ok "obstructed final parent: preflight wrote nothing" || bad "obstructed final parent: preflight wrote nothing"

mkhome dir-at-stable; SH="$NEWHOME"; mkdir -p "$SH/.agents/AGENTS.md"
rc="$(run_in "$SH" --replace)"; check_ne "directory at stable path: refused even with --replace" "$rc" 0
[ -d "$SH/.agents/AGENTS.md" ] && ok "directory at stable path: still a directory" || bad "directory at stable path: still a directory"

mkhome stable-symlink; SSH="$NEWHOME"; mkdir -p "$SSH/.agents"
echo "elsewhere" >"$SSH/elsewhere.md"; ln -s "$SSH/elsewhere.md" "$SSH/.agents/AGENTS.md"
rc="$(run_in "$SSH")"; check "symlink at stable: refused" "$rc" 1
rc="$(run_in "$SSH" --replace)"; check "symlink at stable --replace: exit 0" "$rc" 0
cmp -s "$SSH/.agents/AGENTS.md" "$SRC" && [ ! -L "$SSH/.agents/AGENTS.md" ] \
  && ok "symlink at stable --replace: regular stable installed" || bad "symlink at stable --replace: regular stable installed"
check "symlink at stable --replace: old target untouched" "$(cat "$SSH/elsewhere.md")" "elsewhere"

# --- backups: staged+verified, never overwrite, unusable entries refuse ------
mkhome backup-dir; BH="$NEWHOME"; mkdir -p "$BH/.agents/AGENTS.md.bak-braind"
echo "my own instructions" >"$BH/.agents/AGENTS.md"
rc="$(run_in "$BH" --replace)"; check_ne "directory at backup path: refused" "$rc" 0
check "directory at backup path: stable untouched" "$(cat "$BH/.agents/AGENTS.md")" "my own instructions"

mkhome backup-dangling; BH2="$NEWHOME"; mkdir -p "$BH2/.agents"
echo "my own instructions" >"$BH2/.agents/AGENTS.md"
ln -s "$BH2/no-such-target" "$BH2/.agents/AGENTS.md.bak-braind"
rc="$(run_in "$BH2" --replace)"; check_ne "dangling symlink at backup path: refused" "$rc" 0
check "dangling backup: stable untouched" "$(cat "$BH2/.agents/AGENTS.md")" "my own instructions"

mkhome backup-interrupted; BH3="$NEWHOME"; mkdir -p "$BH3/.agents"
echo "my own instructions" >"$BH3/.agents/AGENTS.md"; fail_stub cp
rc="$(run_stubbed "$BH3" "$STUBDIR" --replace)"
check_ne "interrupted backup: first attempt fails" "$rc" 0
check "interrupted backup: stable untouched" "$(cat "$BH3/.agents/AGENTS.md")" "my own instructions"
[ ! -e "$BH3/.agents/AGENTS.md.bak-braind" ] && [ ! -L "$BH3/.agents/AGENTS.md.bak-braind" ] \
  && ok "interrupted backup: no partial backup published" || bad "interrupted backup: no partial backup published"
rc="$(run_in "$BH3" --replace)"; check "interrupted backup: retry succeeds" "$rc" 0
check "interrupted backup: retry backup complete" "$(cat "$BH3/.agents/AGENTS.md.bak-braind")" "my own instructions"

# --- HOME validation and resolution ---------------------------------------------
rc="$(HOME= "$INSTALL" --dry-run >"$SCRATCH/empty-home.out" 2>&1; echo $?)"
check_ne "empty HOME: refused" "$rc" 0
rc="$(env -u HOME "$INSTALL" --dry-run >"$SCRATCH/unset-home.out" 2>&1; echo $?)"
check_ne "unset HOME: refused" "$rc" 0
rc="$(cd "$SCRATCH" && HOME=relhome "$INSTALL" >"$SCRATCH/rel-home.out" 2>&1; echo $?)"
check "relative HOME: resolved against cwd, exit 0" "$rc" 0
check "relative HOME: link target is the resolved absolute stable" \
  "$(readlink "$SCRATCH/relhome/.codex/AGENTS.md")" "$SCRATCH/relhome/.agents/AGENTS.md"
cmp -s "$SCRATCH/relhome/.agents/AGENTS.md" "$SRC" && ok "relative HOME: stable installed" || bad "relative HOME: stable installed"

mkhome "home with spaces"; SPH="$NEWHOME"
check "HOME with spaces: exit 0" "$(run_in "$SPH")" 0
links_ok "$SPH" && ok "HOME with spaces: links correct" || bad "HOME with spaces: links correct"

# --- exact-destination replacement + unsupported marker node -------------------
mkhome link-to-dir; LDH="$NEWHOME"; mkdir -p "$LDH/.codex" "$LDH/somedir"
echo keepme >"$LDH/somedir/AGENTS.md"; ln -s "$LDH/somedir" "$LDH/.codex/AGENTS.md"
rc="$(run_in "$LDH" --replace)"; check "symlink-to-dir at link --replace: exit 0" "$rc" 0
check "symlink-to-dir at link: directory child untouched" "$(cat "$LDH/somedir/AGENTS.md")" "keepme"
links_ok "$LDH" && ok "symlink-to-dir at link: exact path repointed" || bad "symlink-to-dir at link: exact path repointed"

mkhome stable-link-to-dir; SDH="$NEWHOME"; mkdir -p "$SDH/.agents" "$SDH/stabledir"
echo keepme >"$SDH/stabledir/AGENTS.md"; ln -s "$SDH/stabledir" "$SDH/.agents/AGENTS.md"
rc="$(run_in "$SDH" --replace)"; check "symlink-to-dir at stable --replace: exit 0" "$rc" 0
check "symlink-to-dir at stable: directory child untouched" "$(cat "$SDH/stabledir/AGENTS.md")" "keepme"
cmp -s "$SDH/.agents/AGENTS.md" "$SRC" && [ ! -L "$SDH/.agents/AGENTS.md" ] \
  && ok "symlink-to-dir at stable: regular stable at exact path" || bad "symlink-to-dir at stable: regular stable at exact path"
[ -z "$(find "$SDH/stabledir" ! -name AGENTS.md -mindepth 1 -print -quit)" ] \
  && ok "symlink-to-dir at stable: nothing staged into directory" || bad "symlink-to-dir at stable: nothing staged into directory"

mkhome marker-dir; MDH="$NEWHOME"; run_in "$MDH" >/dev/null
rm "$MDH/.agents/.AGENTS.md.braind-agents"; mkdir "$MDH/.agents/.AGENTS.md.braind-agents"
rc="$(run_in "$MDH")"; check_ne "directory at marker: install refused" "$rc" 0
rc="$(run_in "$MDH" --uninstall)"; check "directory at marker uninstall: exit 0" "$rc" 0
[ -f "$MDH/.agents/AGENTS.md" ] && [ -L "$MDH/.claude/CLAUDE.md" ] \
  && ok "directory at marker uninstall: everything kept" || bad "directory at marker uninstall: everything kept"

# --- reviewer harness detection is independent of agents-created dirs ---------
mkhome review-detect; RH="$NEWHOME"; run_in "$RH" >/dev/null   # creates all 4 harness dirs
found="$(HOME="$RH" "$REVIEW" --print-harnesses 2>"$RH.review.err")"; rc=$?
check "review --print-harnesses: exit 0" "$rc" 0
check "review detection: agents-created dirs alone prove nothing" "$found" ""
mkdir -p "$RH/.codex/skills"; echo '{}' >"$RH/.claude/settings.json"
found="$(HOME="$RH" "$REVIEW" --print-harnesses 2>/dev/null)"
check "review detection: foreign harness state detected" "$found" "claude,codex"
rout="$(HOME="$RH" "$REVIEW" --prefix "$RH/prefix" --dry-run --harnesses "" 2>&1)"
case "$rout" in *".claude/skills"*|*".codex/skills"*|*".gemini/config/skills"*) bad "review --harnesses '': no harness links planned" ;;
  *) ok "review --harnesses '': no harness links planned" ;; esac
rout="$(HOME="$RH" "$REVIEW" --prefix "$RH/prefix" --dry-run --harnesses claude 2>&1)"
case "$rout" in *".claude/skills/agent-review"*) ok "review --harnesses claude: claude links planned" ;;
  *) bad "review --harnesses claude: claude links planned" ;; esac
case "$rout" in *".codex/skills/agent-review"*) bad "review --harnesses claude: codex links not planned" ;;
  *) ok "review --harnesses claude: codex links not planned" ;; esac

# --- publication rollback: marker rename + final link rename -----------------
setup_managed rollback-marker; RMH="$NEWHOME"; fail_rename_to ".AGENTS.md.braind-agents"
rc="$(run_stubbed "$RMH" "$STUBDIR" --source "$NEWSRC")"
check_ne "marker rename failure: exit nonzero" "$rc" 0
cmp -s "$RMH/.agents/AGENTS.md" "$SRC" && ok "marker rename failure: old stable restored" || bad "marker rename failure: old stable restored"
check "marker rename failure: old marker restored" "$(cat "$RMH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
links_ok "$RMH" && ok "marker rename failure: links intact" || bad "marker rename failure: links intact"
rc="$(HOME="$RMH" "$INSTALL" --source "$NEWSRC" >"$RMH.out" 2>&1; echo $?)"
check "marker rename failure: retry succeeds" "$rc" 0
cmp -s "$RMH/.agents/AGENTS.md" "$NEWSRC" && ok "marker rename failure: retry new bytes" || bad "marker rename failure: retry new bytes"

mkhome rollback-final-link; RFH="$NEWHOME"; mkdir -p "$RFH/.claude"
echo other >"$RFH/other.md"; ln -s "$RFH/other.md" "$RFH/.claude/CLAUDE.md"
fail_rename_to ".gemini/config/AGENTS.md"
rc="$(run_stubbed "$RFH" "$STUBDIR" --replace)"
check_ne "final link rename failure: exit nonzero" "$rc" 0
[ ! -e "$RFH/.agents/AGENTS.md" ] && ok "final link failure: stable rolled back to absent" || bad "final link failure: stable rolled back to absent"
[ ! -e "$RFH/.agents/.AGENTS.md.braind-agents" ] && ok "final link failure: ownership not committed" || bad "final link failure: ownership not committed"
check "final link failure: prior foreign link restored" "$(readlink "$RFH/.claude/CLAUDE.md")" "$RFH/other.md"
[ ! -L "$RFH/.codex/AGENTS.md" ] && [ ! -L "$RFH/.gemini/config/AGENTS.md" ] \
  && ok "final link failure: published links rolled back" || bad "final link failure: published links rolled back"
rc="$(run_in "$RFH" --replace)"; check "final link failure: retry succeeds" "$rc" 0
links_ok "$RFH" && ok "final link failure: retry links in place" || bad "final link failure: retry links in place"

mkhome rollback-symlink-dest; RSH="$NEWHOME"; mkdir -p "$RSH/.agents" "$RSH/somedir"
ln -s "$RSH/somedir" "$RSH/.agents/AGENTS.md"; fail_stub python3
rc="$(run_stubbed "$RSH" "$STUBDIR" --replace)"
check_ne "rename failure at symlink stable: exit nonzero" "$rc" 0
check "rename failure: prior symlink not pre-unlinked" "$(readlink "$RSH/.agents/AGENTS.md")" "$RSH/somedir"

# --- aliased harness directory collides with the stable entry ----------------
mkhome alias-codex; AH="$NEWHOME"; mkdir -p "$AH/.agents"; ln -s "$AH/.agents" "$AH/.codex"
rc="$(run_in "$AH")"; check_ne "codex dir aliased to .agents: refused" "$rc" 0
[ ! -e "$AH/.agents/AGENTS.md" ] && [ ! -L "$AH/.agents/AGENTS.md" ] \
  && ok "aliased codex: no stable (and no self-link) written" || bad "aliased codex: no stable (and no self-link) written"
[ ! -e "$AH/.agents/.AGENTS.md.braind-agents" ] && ok "aliased codex: no marker written" || bad "aliased codex: no marker written"
rc="$(run_in "$AH" --dry-run)"; check_ne "aliased codex: dry-run also refused" "$rc" 0

# --- uninstall ownership: the link must go through the stable PATH itself ----
mkhome same-referent; SRH="$NEWHOME"; run_in "$SRH" >/dev/null
echo "shared referent" >"$SRH/shared.md"
rm "$SRH/.agents/AGENTS.md"; ln -s "$SRH/shared.md" "$SRH/.agents/AGENTS.md"
rm "$SRH/.claude/CLAUDE.md"; ln -s "$SRH/shared.md" "$SRH/.claude/CLAUDE.md"
rc="$(run_in "$SRH" --uninstall)"; check "same-referent uninstall: exit 0" "$rc" 0
[ -L "$SRH/.claude/CLAUDE.md" ] && ok "same-referent: independent link kept" || bad "same-referent: independent link kept"
[ ! -L "$SRH/.codex/AGENTS.md" ] && ok "same-referent: through-stable link removed" || bad "same-referent: through-stable link removed"
[ -L "$SRH/.agents/AGENTS.md" ] && ok "same-referent: stable symlink kept" || bad "same-referent: stable symlink kept"
[ ! -e "$SRH/.agents/.AGENTS.md.braind-agents" ] && ok "same-referent: marker retired" || bad "same-referent: marker retired"

# --- exact marker bytes: NUL / extra newlines are malformed -------------------
mkhome marker-bytes; MBH="$NEWHOME"; run_in "$MBH" >/dev/null
printf '%s\0\n\n' "$SRC_DIGEST" >"$MBH/.agents/.AGENTS.md.braind-agents"
rc="$(run_in "$MBH" --uninstall)"; check "NUL+extra-newline marker uninstall: exit 0" "$rc" 0
[ -f "$MBH/.agents/AGENTS.md" ] && ok "malformed marker bytes: stable kept" || bad "malformed marker bytes: stable kept"
links_ok "$MBH" && ok "malformed marker bytes: every link kept" || bad "malformed marker bytes: every link kept"
rc="$(run_in "$MBH")"; check_ne "malformed marker bytes: install refused" "$rc" 0

# --- backup preserves a restrictive mode ---------------------------------------
mkhome backup-mode; BMH="$NEWHOME"; mkdir -p "$BMH/.agents"
echo "private instructions" >"$BMH/.agents/AGENTS.md"; chmod 600 "$BMH/.agents/AGENTS.md"
rc="$(run_in "$BMH" --replace)"; check "0600 stable --replace: exit 0" "$rc" 0
check "backup mode: 0600 stays 600" "$(mode_of "$BMH/.agents/AGENTS.md.bak-braind")" "600"

# --- reviewer preview validates destination parents ----------------------------
mkhome review-obstructed; ROH="$NEWHOME"; mkdir -p "$ROH/.agents"; echo blocker >"$ROH/.agents/skills"
HOME="$ROH" "$REVIEW" --prefix "$ROH/prefix" --dry-run --harnesses "" >"$ROH.review.out" 2>&1; rc=$?
check_ne "review preview: regular file at skills parent refused" "$rc" 0
mkhome review-obstructed2; RO2="$NEWHOME"; echo blocker >"$RO2/blocker"
HOME="$RO2" "$REVIEW" --prefix "$RO2/blocker/sub" --dry-run --harnesses "" >"$RO2.review.out" 2>&1; rc=$?
check_ne "review preview: destination beneath a regular file refused" "$rc" 0

# --- root preflight: conflict probes through the root entry point --------------
ROOT_INSTALL="$ROOT/../../install.sh"
mkrootstub() { # mkrootstub <name> <muse-body> -> $RSTUB, cargo log at $SCRATCH/$1.cargolog
  RSTUB="$SCRATCH/rootstub-$1"; mkdir -p -- "$RSTUB" || exit 1
  { printf '#!/bin/sh\necho cargo >>"%s"\n' "$SCRATCH/$1.cargolog"; } >"$RSTUB/cargo"
  printf '#!/bin/sh\n%s\n' "$2" >"$RSTUB/muse"
  for cli in claude codex agy pi; do printf '#!/bin/sh\nexit 0\n' >"$RSTUB/$cli"; done
  chmod +x "$RSTUB/cargo" "$RSTUB/muse" "$RSTUB/claude" "$RSTUB/codex" "$RSTUB/agy" "$RSTUB/pi" || exit 1
}
run_root() { # run_root <home> <stubdir> [args...]
  local home="$1" stub="$2"; shift 2
  PATH="$stub:$PATH" HOME="$home" "$ROOT_INSTALL" --name braind-test \
    --home "$home/braindhome" --prefix "$home/prefix" --port 28999 "$@" >"$home.root.out" 2>&1; echo $?
}
mkhome root-review-blocked; RRH="$NEWHOME"; mkdir -p "$RRH/.agents"; echo blocker >"$RRH/.agents/skills"
mkrootstub reviewblocked 'echo "{\"servers\":[]}"'
rc="$(run_root "$RRH" "$RSTUB" --agents)"; check_ne "root: obstructed reviewer parent refused" "$rc" 0
[ ! -e "$RRH/.agents/AGENTS.md" ] && ok "root reviewer refusal: AGENTS not published" || bad "root reviewer refusal: AGENTS not published"
[ ! -e "$SCRATCH/reviewblocked.cargolog" ] && ok "root reviewer refusal: cargo untouched" || bad "root reviewer refusal: cargo untouched"

mkhome root-muse-fail; RMFH="$NEWHOME"; mkrootstub musefail 'exit 1'
rc="$(run_root "$RMFH" "$RSTUB")"; check_ne "root: failing Muse query refused" "$rc" 0
[ ! -e "$RMFH/.agents/AGENTS.md" ] && ok "root muse query refusal: AGENTS not published" || bad "root muse query refusal: AGENTS not published"
[ ! -e "$SCRATCH/musefail.cargolog" ] && ok "root muse query refusal: cargo untouched" || bad "root muse query refusal: cargo untouched"

mkhome root-muse-garbage; RMGH="$NEWHOME"; mkrootstub musegarbage 'echo not-json'
rc="$(run_root "$RMGH" "$RSTUB")"; check_ne "root: unparseable Muse output refused" "$rc" 0
[ ! -e "$RMGH/.agents/AGENTS.md" ] && ok "root muse parse refusal: AGENTS not published" || bad "root muse parse refusal: AGENTS not published"
[ ! -e "$SCRATCH/musegarbage.cargolog" ] && ok "root muse parse refusal: cargo untouched" || bad "root muse parse refusal: cargo untouched"

mkhome root-dry; RDH="$NEWHOME"; mkrootstub rootdry 'echo "{\"servers\":[]}"'
rc="$(run_root "$RDH" "$RSTUB" --dry-run --agents)"; check "root dry-run --agents: exit 0" "$rc" 0
[ -z "$(find "$RDH" -mindepth 1 -print -quit)" ] && ok "root dry-run: home still empty" || bad "root dry-run: home still empty"

# --- turn 3: TERM between the stable and marker renames rolls back ------------
setup_managed term-publish; TH="$NEWHOME"; term_after_stable_rename
rc="$(run_stubbed "$TH" "$STUBDIR" --source "$NEWSRC")"
check "TERM mid-publication: exit 143" "$rc" 143
cmp -s "$TH/.agents/AGENTS.md" "$SRC" && ok "TERM mid-publication: prior stable restored" || bad "TERM mid-publication: prior stable restored"
check "TERM mid-publication: prior marker restored" "$(cat "$TH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
links_ok "$TH" && ok "TERM mid-publication: links intact" || bad "TERM mid-publication: links intact"
rc="$(run_in "$TH" --source "$NEWSRC")"; check "TERM mid-publication: retry succeeds" "$rc" 0
cmp -s "$TH/.agents/AGENTS.md" "$NEWSRC" && ok "TERM mid-publication: retry new bytes" || bad "TERM mid-publication: retry new bytes"
check "TERM mid-publication: retry marker matches stable" "$(cat "$TH/.agents/.AGENTS.md.braind-agents")" "$(sha256sum "$NEWSRC" | cut -d' ' -f1)"

# --- turn 3: overlapping installs serialize; final digest matches the stable --
setup_managed overlap; OVH="$NEWHOME"; SRC3="$SCRATCH/new-source-3.md"
{ cat "$NEWSRC"; echo "<!-- v3 -->"; } >"$SRC3"
pause_before_marker
PATH="$STUBDIR:$PATH" HOME="$OVH" "$INSTALL" --source "$NEWSRC" >"$OVH.a.out" 2>&1 & apid=$!
i=0; while [ ! -e "$STUBDIR/paused" ] && [ "$i" -lt 200 ]; do i=$((i+1)); sleep 0.05; done
[ -e "$STUBDIR/paused" ] && ok "overlap: first install paused mid-publication" || bad "overlap: first install paused mid-publication"
HOME="$OVH" "$INSTALL" --source "$SRC3" >"$OVH.b.out" 2>&1 & bpid=$!
sleep 1
kill -0 "$bpid" 2>/dev/null && ok "overlap: second install waits (serialized)" || bad "overlap: second install waits (serialized)"
: >"$STUBDIR/release"
wait "$apid"; arc=$?; wait "$bpid"; brc=$?
check "overlap: first install exit 0" "$arc" 0
check "overlap: second install exit 0" "$brc" 0
cmp -s "$OVH/.agents/AGENTS.md" "$SRC3" && ok "overlap: second (serialized) bytes win" || bad "overlap: second (serialized) bytes win"
check "overlap: marker digest matches actual stable bytes" "$(cat "$OVH/.agents/.AGENTS.md.braind-agents")" "$(sha256sum "$OVH/.agents/AGENTS.md" | cut -d' ' -f1)"
links_ok "$OVH" && ok "overlap: links intact" || bad "overlap: links intact"

# --- turn 3: rollback restores a regular hard link, never leaves our symlink --
setup_managed rollback-hardlink; HLH="$NEWHOME"
rm "$HLH/.claude/CLAUDE.md"; ln "$HLH/.agents/AGENTS.md" "$HLH/.claude/CLAUDE.md"
fail_rename_to ".AGENTS.md.braind-agents"
rc="$(run_stubbed "$HLH" "$STUBDIR" --replace)"
check_ne "hard-link marker failure: exit nonzero" "$rc" 0
if [ -f "$HLH/.claude/CLAUDE.md" ] && [ ! -L "$HLH/.claude/CLAUDE.md" ] && [ "$HLH/.claude/CLAUDE.md" -ef "$HLH/.agents/AGENTS.md" ]; then
  ok "hard-link rollback: regular hard link to stable restored"
else bad "hard-link rollback: regular hard link to stable restored"; fi
cmp -s "$HLH/.agents/AGENTS.md" "$SRC" && ok "hard-link rollback: stable intact" || bad "hard-link rollback: stable intact"
check "hard-link rollback: marker intact" "$(cat "$HLH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
rc="$(run_in "$HLH" --replace)"; check "hard-link rollback: retry succeeds" "$rc" 0
links_ok "$HLH" && ok "hard-link rollback: retry links in place" || bad "hard-link rollback: retry links in place"

# --- turn 3: missing realpath/python3 refuse early, layout intact -------------
setup_managed missing-realpath; MRH="$NEWHOME"
restricted_path norealpath dirname basename python3 sha256sum stat cat cmp readlink mktemp cp chmod ln rm mv mkdir
rc="$(PATH="$RPDIR" HOME="$MRH" "$BASH_BIN" "$INSTALL" --source "$NEWSRC" >"$MRH.out" 2>&1; echo $?)"
check_ne "missing realpath: early refusal" "$rc" 0
cmp -s "$MRH/.agents/AGENTS.md" "$SRC" && ok "missing realpath: stable untouched" || bad "missing realpath: stable untouched"
check "missing realpath: marker untouched" "$(cat "$MRH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
links_ok "$MRH" && ok "missing realpath: links untouched" || bad "missing realpath: links untouched"

setup_managed missing-python; MPH="$NEWHOME"
restricted_path nopython dirname basename realpath sha256sum stat cat cmp readlink mktemp cp chmod ln rm mv mkdir
rc="$(PATH="$RPDIR" HOME="$MPH" "$BASH_BIN" "$INSTALL" --source "$NEWSRC" >"$MPH.out" 2>&1; echo $?)"
check_ne "missing python3: early refusal" "$rc" 0
cmp -s "$MPH/.agents/AGENTS.md" "$SRC" && ok "missing python3: stable untouched" || bad "missing python3: stable untouched"
check "missing python3: marker untouched" "$(cat "$MPH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
links_ok "$MPH" && ok "missing python3: links untouched (no pre-unlink fallback)" || bad "missing python3: links untouched (no pre-unlink fallback)"

# --- turn 3: error/malformed Muse list responses are unknown at the root -----
mkhome root-muse-error; RMEH="$NEWHOME"; mkrootstub museerror 'echo "{\"error\":\"settings unavailable\"}"'
rc="$(run_root "$RMEH" "$RSTUB")"; check_ne "root: muse error object refused" "$rc" 0
[ ! -e "$RMEH/.agents/AGENTS.md" ] && ok "root muse error refusal: AGENTS not published" || bad "root muse error refusal: AGENTS not published"
[ ! -e "$SCRATCH/museerror.cargolog" ] && ok "root muse error refusal: cargo untouched" || bad "root muse error refusal: cargo untouched"

mkhome root-muse-nullentry; RMNH="$NEWHOME"; mkrootstub musenull 'echo "{\"servers\":[null]}"'
rc="$(run_root "$RMNH" "$RSTUB")"; check_ne "root: malformed muse server entry refused" "$rc" 0
[ ! -e "$RMNH/.agents/AGENTS.md" ] && ok "root muse malformed refusal: AGENTS not published" || bad "root muse malformed refusal: AGENTS not published"
[ ! -e "$SCRATCH/musenull.cargolog" ] && ok "root muse malformed refusal: cargo untouched" || bad "root muse malformed refusal: cargo untouched"

# --- turn 4: lock acquisition never truncates or follows a lock alias -------
mkhome lock-alias; LAH="$NEWHOME"; mkdir -p "$LAH/.agents"
echo "lock victim bytes" >"$LAH/victim.md"; ln -s "$LAH/victim.md" "$LAH/.agents/.braind-agents.lock"
rc="$(run_in "$LAH")"; check "lock symlink alias: install exit 0" "$rc" 0
check "lock symlink alias: victim bytes preserved" "$(cat "$LAH/victim.md")" "lock victim bytes"
mkhome lock-regular; LRH="$NEWHOME"; mkdir -p "$LRH/.agents"
printf 'lock sentinel bytes\n' >"$LRH/.agents/.braind-agents.lock"
rc="$(run_in "$LRH")"; check "lock regular file: install exit 0" "$rc" 0
check "lock regular file: sentinel not truncated" "$(cat "$LRH/.agents/.braind-agents.lock")" "lock sentinel bytes"
mkhome lock-alias-refused; LARH="$NEWHOME"; mkdir -p "$LARH/.agents"
echo "my own instructions" >"$LARH/.agents/AGENTS.md"; echo "refused victim" >"$LARH/victim2.md"
ln -s "$LARH/victim2.md" "$LARH/.agents/.braind-agents.lock"
rc="$(run_in "$LARH")"; check_ne "lock alias refused install: exit nonzero" "$rc" 0
check "lock alias refused install: victim preserved" "$(cat "$LARH/victim2.md")" "refused victim"

# --- turn 4: uninstall on a never-installed HOME creates nothing --------------
mkhome never-installed; NIH="$NEWHOME"
rc="$(run_in "$NIH" --uninstall)"; check "never-installed uninstall: exit 0" "$rc" 0
[ -z "$(find "$NIH" -mindepth 1 -print -quit)" ] && ok "never-installed uninstall: home still empty" || bad "never-installed uninstall: home still empty"
NHABS="$SCRATCH/never-home-absent"
rc="$(HOME="$NHABS" "$INSTALL" --uninstall >"$SCRATCH/never-home.out" 2>&1; echo $?)"
check "absent-HOME uninstall: exit 0" "$rc" 0
[ ! -e "$NHABS" ] && [ ! -L "$NHABS" ] && ok "absent-HOME uninstall: HOME still absent" || bad "absent-HOME uninstall: HOME still absent"

# --- turn 4: dry-run reads a consistent layout during publication ------------
setup_managed dry-during-publish; DPH="$NEWHOME"; pause_before_marker
rm -f "$STUBDIR/paused" "$STUBDIR/release"
PATH="$STUBDIR:$PATH" HOME="$DPH" "$INSTALL" --source "$NEWSRC" >"$DPH.pub.out" 2>&1 & ppid_pub=$!
i=0; while [ ! -e "$STUBDIR/paused" ] && [ "$i" -lt 200 ]; do i=$((i+1)); sleep 0.05; done
[ -e "$STUBDIR/paused" ] && ok "dry during publish: publisher paused" || bad "dry during publish: publisher paused"
HOME="$DPH" "$INSTALL" --dry-run --source "$NEWSRC" >"$DPH.dry.out" 2>&1 & dpid=$!
sleep 1
kill -0 "$dpid" 2>/dev/null && ok "dry during publish: preview waits for a consistent layout" || bad "dry during publish: preview waits for a consistent layout"
case "$(cat "$DPH.dry.out" 2>/dev/null)" in *"Inspect and remove it by hand"*|*"not a regular single-link"*) bad "dry during publish: never diagnoses valid marker corrupt" ;; *) ok "dry during publish: never diagnoses valid marker corrupt" ;; esac
: >"$STUBDIR/release"
wait "$ppid_pub"; prc=$?; wait "$dpid"; drc=$?
check "dry during publish: publisher exit 0" "$prc" 0
check "dry during publish: preview exit 0 after publish" "$drc" 0
case "$(cat "$DPH.dry.out")" in *"Inspect and remove it by hand"*|*"not a regular single-link"*) bad "dry after publish: no corruption diagnosis" ;; *) ok "dry after publish: no corruption diagnosis" ;; esac
check "dry during publish: marker matches stable" "$(cat "$DPH/.agents/.AGENTS.md.braind-agents")" "$(sha256sum "$DPH/.agents/AGENTS.md" | cut -d' ' -f1)"

# --- turn 4: TERM during post-commit replica cleanup still succeeds cleanly --
setup_managed postcommit-term; PTH="$NEWHOME"
NEW_DIGEST="$(sha256sum "$NEWSRC" | cut -d' ' -f1)"
term_on_postcommit_rm "$PTH" "$NEW_DIGEST"
rc="$(run_stubbed "$PTH" "$STUBDIR" --source "$NEWSRC")"
check "post-commit TERM: exit 0 (success not reported as failure)" "$rc" 0
[ -e "$STUBDIR/fired" ] && ok "post-commit TERM: signal actually delivered" || bad "post-commit TERM: signal actually delivered"
cmp -s "$PTH/.agents/AGENTS.md" "$NEWSRC" && ok "post-commit TERM: new stable in place" || bad "post-commit TERM: new stable in place"
check "post-commit TERM: marker is new digest" "$(cat "$PTH/.agents/.AGENTS.md.braind-agents")" "$NEW_DIGEST"
[ -z "$(find "$PTH" -name '.braind-rollback-*' -print -quit)" ] && ok "post-commit TERM: every replica cleaned up" || bad "post-commit TERM: every replica cleaned up"

# --- turn 4: overlapping root --agents from distinct checkouts stay coherent -
mk_checkout() { # mk_checkout <name> <tag> -> $CKOUT minimal root-installable copy
  CKOUT="$SCRATCH/checkout-$1"; mkdir -p "$CKOUT/clients/agents" "$CKOUT/clients/claude-code/bin" "$CKOUT/clients/braind-md" "$CKOUT/docs" || exit 1
  cp "$ROOT_INSTALL" "$CKOUT/install.sh" || exit 1
  { cat "$SRC"; printf '<!-- checkout %s -->\n' "$2"; } >"$CKOUT/AGENTS.md" || exit 1
  cp "$INSTALL" "$CKOUT/clients/agents/install.sh" || exit 1
  cp "$ROOT/../braind-md/install.sh" "$CKOUT/clients/braind-md/install.sh" || exit 1
  cp "$ROOT/../../docs/BRAIND.md" "$CKOUT/docs/BRAIND.md" || exit 1
  cp -r "$ROOT/../review" "$CKOUT/clients/review" || exit 1
  cp "$ROOT/../../clients/claude-code/bin/braind-auth-headers.sh" "$CKOUT/clients/claude-code/bin/" || exit 1
  printf '[workspace]\n' >"$CKOUT/Cargo.toml" || exit 1
}
mk_root_cargo_stub() { # mk_root_cargo_stub <name> <checkout> <pause:0|1>
  RSTUB="$SCRATCH/rootstub-$1"; mkdir -p -- "$RSTUB" || exit 1
  printf '#!/bin/sh\n%s\n' 'echo "{\"servers\":[]}"' >"$RSTUB/muse" || exit 1
  for cli in claude codex agy pi; do printf '#!/bin/sh\nexit 0\n' >"$RSTUB/$cli"; done
  { printf '#!/bin/sh\nmkdir -p "%s/target/release" || exit 1\nprintf "dummy-daemon\\n" >"%s/target/release/braind" || exit 1\nchmod +x "%s/target/release/braind" || exit 1\n' "$2" "$2" "$2"
    if [ "$3" = 1 ]; then printf ': >"%s/cargo-paused"\ni=0; while [ ! -e "%s/cargo-release" ] && [ "$i" -lt 400 ]; do i=$((i+1)); sleep 0.05; done\n' "$RSTUB" "$RSTUB"; fi
  } >"$RSTUB/cargo" || exit 1
  chmod +x "$RSTUB/muse" "$RSTUB/cargo" "$RSTUB/claude" "$RSTUB/codex" "$RSTUB/agy" "$RSTUB/pi" || exit 1
}
mkhome root-overlap; ROHOME="$NEWHOME"
mk_checkout a A; CKA="$CKOUT"; mk_checkout b B; CKB="$CKOUT"
mk_root_cargo_stub rootoverlap-a "$CKA" 1; RSTUB_A="$RSTUB"
mk_root_cargo_stub rootoverlap-b "$CKB" 0; RSTUB_B="$RSTUB"
PATH="$RSTUB_A:$PATH" HOME="$ROHOME" "$CKA/install.sh" --name braind-test --home "$ROHOME/braindhome" \
  --prefix "$ROHOME/prefix" --port 28999 --agents >"$ROHOME.root-a.out" 2>&1 & rapid=$!
i=0; while [ ! -e "$RSTUB_A/cargo-paused" ] && [ "$i" -lt 400 ]; do i=$((i+1)); sleep 0.05; done
[ -e "$RSTUB_A/cargo-paused" ] && ok "root overlap: checkout A paused at cargo" || bad "root overlap: checkout A paused at cargo"
PATH="$RSTUB_B:$PATH" HOME="$ROHOME" "$CKB/install.sh" --name braind-test --home "$ROHOME/braindhome" \
  --prefix "$ROHOME/prefix" --port 28999 --agents >"$ROHOME.root-b.out" 2>&1; rbrc=$?
check "root overlap: checkout B root exit 0" "$rbrc" 0
: >"$RSTUB_A/cargo-release"
wait "$rapid"; rarc=$?
check "root overlap: checkout A root exit 0" "$rarc" 0
ck_stable= ck_review=
cmp -s "$ROHOME/.agents/AGENTS.md" "$CKA/AGENTS.md" && ck_stable=A
cmp -s "$ROHOME/.agents/AGENTS.md" "$CKB/AGENTS.md" && ck_stable=B
[ "$(readlink "$ROHOME/.agents/review" 2>/dev/null)" = "$CKA/clients/review" ] && ck_review=A
[ "$(readlink "$ROHOME/.agents/review" 2>/dev/null)" = "$CKB/clients/review" ] && ck_review=B
check "root overlap: instructions from a single checkout" "$ck_stable" "B"
check "root overlap: reviewer links from the same checkout as instructions" "$ck_review" "$ck_stable"
check "root overlap: skill link from the same checkout" "$(readlink "$ROHOME/.agents/skills/agent-review" 2>/dev/null)" "$CKB/clients/review/skills/agent-review"
check "root overlap: marker matches stable" "$(cat "$ROHOME/.agents/.AGENTS.md.braind-agents")" "$(sha256sum "$ROHOME/.agents/AGENTS.md" | cut -d' ' -f1)"

# --- turn 5: --name agent-review collides with the reviewer launcher ---------
mkhome root-name-collision; NCH="$NEWHOME"; mkrootstub namecollision 'echo "{\"servers\":[]}"'
PATH="$RSTUB:$PATH" HOME="$NCH" "$ROOT_INSTALL" --name agent-review --agents \
  --home "$NCH/braindhome" --prefix "$NCH/prefix" --port 28999 >"$NCH.root.out" 2>&1; rc=$?
check_ne "root --name agent-review --agents: refused" "$rc" 0
case "$(cat "$NCH.root.out")" in *agent-review*) ok "root name collision: refusal names the destination" ;; *) bad "root name collision: refusal names the destination" ;; esac
[ ! -e "$NCH/.agents/AGENTS.md" ] && ok "root name collision: AGENTS not published" || bad "root name collision: AGENTS not published"
[ ! -e "$NCH/.agents/review" ] && [ ! -L "$NCH/prefix/bin/agent-review" ] \
  && ok "root name collision: reviewer not published" || bad "root name collision: reviewer not published"
[ ! -e "$SCRATCH/namecollision.cargolog" ] && ok "root name collision: cargo untouched" || bad "root name collision: cargo untouched"
PATH="$RSTUB:$PATH" HOME="$NCH" "$ROOT_INSTALL" --name agent-review --agents --dry-run \
  --home "$NCH/braindhome" --prefix "$NCH/prefix" --port 28999 >"$NCH.root-dry.out" 2>&1; rc=$?
check_ne "root --name agent-review --agents --dry-run: also refused" "$rc" 0

# --- turn 5: root validates HOME before deriving paths or any helper ----------
mkrootstub emptyhome 'echo "{\"servers\":[]}"'
printf '#!/bin/sh\necho "mkdir $@" >>"%s"\nexit 0\n' "$SCRATCH/emptyhome.mkdirlog" >"$RSTUB/mkdir"; chmod +x "$RSTUB/mkdir"
PATH="$RSTUB:$PATH" HOME= "$ROOT_INSTALL" --name braind-test --agents \
  --home "$SCRATCH/eh-braindhome" --prefix "$SCRATCH/eh-prefix" --port 28999 >"$SCRATCH/eh.out" 2>&1; rc=$?
check_ne "root empty HOME: refused" "$rc" 0
[ ! -e "$SCRATCH/emptyhome.mkdirlog" ] && ok "root empty HOME: mkdir never called (no /.agents)" \
  || bad "root empty HOME: mkdir never called (no /.agents) (log: $(cat "$SCRATCH/emptyhome.mkdirlog"))"
[ ! -e "$SCRATCH/emptyhome.cargolog" ] && ok "root empty HOME: cargo untouched" || bad "root empty HOME: cargo untouched"
env -u HOME PATH="$RSTUB:$PATH" "$ROOT_INSTALL" --name braind-test \
  --home "$SCRATCH/eh-braindhome" --prefix "$SCRATCH/eh-prefix" --port 28999 >"$SCRATCH/eh2.out" 2>&1; rc=$?
check_ne "root unset HOME: refused" "$rc" 0
HOME= "$REVIEW" --print-harnesses >"$SCRATCH/eh3.out" 2>&1; rc=$?
check_ne "review empty HOME: refused" "$rc" 0

# --- turn 5: harness snapshot is taken under the layout lock ------------------
mkhome harness-snapshot; HSH="$NEWHOME"; mkdir -p "$HSH/.claude"
echo other >"$HSH/other.md"; ln -s "$HSH/other.md" "$HSH/.claude/CLAUDE.md"
pause_before_marker; rm -f "$STUBDIR/paused" "$STUBDIR/release"
PATH="$STUBDIR:$PATH" HOME="$HSH" "$INSTALL" --replace >"$HSH.pub.out" 2>&1 & hspub=$!
i=0; while [ ! -e "$STUBDIR/paused" ] && [ "$i" -lt 200 ]; do i=$((i+1)); sleep 0.05; done
[ -e "$STUBDIR/paused" ] && ok "harness snapshot: publisher paused mid-publication" || bad "harness snapshot: publisher paused mid-publication"
[ -n "$(find "$HSH/.claude" -name '.braind-rollback-*' -print -quit)" ] \
  && ok "harness snapshot: rollback replica present in harness home during pause" \
  || bad "harness snapshot: rollback replica present in harness home during pause"
HOME="$HSH" "$REVIEW" --print-harnesses >"$HSH.print.out" 2>&1 & hsprint=$!
mkrootstub harnesssnap 'echo "{\"servers\":[]}"'
PATH="$RSTUB:$PATH" HOME="$HSH" "$ROOT_INSTALL" --name braind-test --home "$HSH/braindhome" \
  --prefix "$HSH/prefix" --port 28999 --dry-run --agents >"$HSH.root.out" 2>&1 & hsroot=$!
sleep 1
kill -0 "$hsprint" 2>/dev/null && ok "harness snapshot: standalone discovery waits for the lock" || bad "harness snapshot: standalone discovery waits for the lock"
: >"$STUBDIR/release"
wait "$hspub"; hspubrc=$?; wait "$hsprint"; hsprrc=$?; wait "$hsroot"; hsrootrc=$?
check "harness snapshot: publisher exit 0" "$hspubrc" 0
check "harness snapshot: discovery exit 0" "$hsprrc" 0
check "harness snapshot: rollback replica never selects claude" "$(cat "$HSH.print.out")" ""
check "harness snapshot: root dry-run exit 0" "$hsrootrc" 0
case "$(cat "$HSH.root.out")" in *".claude/skills"*) bad "harness snapshot: root --agents plans no claude skills from a replica" ;; *) ok "harness snapshot: root --agents plans no claude skills from a replica" ;; esac
mkhome harness-snapshot-standalone; HS2="$NEWHOME"; mkdir -p "$HS2/.claude"
echo other >"$HS2/other.md"; ln -s "$HS2/other.md" "$HS2/.claude/CLAUDE.md"
pause_before_marker; rm -f "$STUBDIR/paused" "$STUBDIR/release"
PATH="$STUBDIR:$PATH" HOME="$HS2" "$INSTALL" --replace >"$HS2.pub.out" 2>&1 & hs2pub=$!
i=0; while [ ! -e "$STUBDIR/paused" ] && [ "$i" -lt 200 ]; do i=$((i+1)); sleep 0.05; done
HOME="$HS2" "$REVIEW" --prefix "$HS2/rprefix" >"$HS2.review.out" 2>&1 & hsrev=$!
sleep 1
kill -0 "$hsrev" 2>/dev/null && ok "harness snapshot: standalone review install waits for the lock" || bad "harness snapshot: standalone review install waits for the lock"
: >"$STUBDIR/release"
wait "$hs2pub"; hs2pubrc=$?; wait "$hsrev"; hsrevrc=$?
check "harness snapshot: standalone publisher exit 0" "$hs2pubrc" 0
check "harness snapshot: standalone review exit 0" "$hsrevrc" 0
[ ! -e "$HS2/.claude/skills" ] && ok "harness snapshot: standalone review links no claude skills from a replica" \
  || bad "harness snapshot: standalone review links no claude skills from a replica"

# --- turn 5: the inherited lock flag is verified against fd 9 ------------------
setup_managed stale-flag; SFH="$NEWHOME"; pause_before_marker; rm -f "$STUBDIR/paused" "$STUBDIR/release"
PATH="$STUBDIR:$PATH" HOME="$SFH" "$INSTALL" --source "$NEWSRC" >"$SFH.pub.out" 2>&1 & sfpub=$!
i=0; while [ ! -e "$STUBDIR/paused" ] && [ "$i" -lt 200 ]; do i=$((i+1)); sleep 0.05; done
[ -e "$STUBDIR/paused" ] && ok "inherited flag: publisher paused holding the lock" || bad "inherited flag: publisher paused holding the lock"
BRAIND_AGENTS_LOCK_HELD=1 HOME="$SFH" "$INSTALL" --dry-run >"$SFH.stale.out" 2>&1 & sfstale=$!
BRAIND_AGENTS_LOCK_HELD=1 HOME="$SFH" "$REVIEW" --prefix "$SFH/prefix" --dry-run --harnesses "" >"$SFH.rstale.out" 2>&1 & sfrstale=$!
BRAIND_AGENTS_LOCK_HELD=1 HOME="$SFH" bash -c 'exec 9<"$1"; shift; exec "$@"' _ "$SFH/.claude" "$INSTALL" --dry-run >"$SFH.wrongfd.out" 2>&1 & sfwrong=$!
BRAIND_AGENTS_LOCK_HELD=1 HOME="$SFH" bash -c 'exec 9<"$1"; shift; exec "$@"' _ "$SFH/.agents" "$INSTALL" --dry-run >"$SFH.unlockedfd.out" 2>&1 & sfunlocked=$!
sleep 1
kill -0 "$sfstale" 2>/dev/null && ok "stale flag, fd9 closed: agents preview waits (ordinary lock)" || bad "stale flag, fd9 closed: agents preview waits (ordinary lock)"
kill -0 "$sfrstale" 2>/dev/null && ok "stale flag, fd9 closed: review preview waits (ordinary lock)" || bad "stale flag, fd9 closed: review preview waits (ordinary lock)"
kill -0 "$sfwrong" 2>/dev/null && ok "flag with fd9 on another directory: waits (ordinary lock)" || bad "flag with fd9 on another directory: waits (ordinary lock)"
kill -0 "$sfunlocked" 2>/dev/null && ok "flag with unlocked fd9 on the right directory: waits (locks the descriptor)" || bad "flag with unlocked fd9 on the right directory: waits (locks the descriptor)"
: >"$STUBDIR/release"
wait "$sfpub"; sfpubrc=$?; wait "$sfstale"; sfstaterc=$?; wait "$sfrstale"; sfrstalerc=$?
wait "$sfwrong"; sfwrongrc=$?; wait "$sfunlocked"; sfunlockedrc=$?
check "inherited flag: publisher exit 0" "$sfpubrc" 0
check "stale flag: agents preview exit 0 after release" "$sfstaterc" 0
check "stale flag: review preview exit 0 after release" "$sfrstalerc" 0
check "wrong-directory fd9: exit 0 after release" "$sfwrongrc" 0
check "unlocked fd9: exit 0 after release" "$sfunlockedrc" 0

# --- turn 5: TERM at the commit transition still reports success ---------------
mkhome commit-transition; CTH="$NEWHOME"
CKT="$SCRATCH/ck-transition"; mkdir -p "$CKT/clients/agents" || exit 1
cp "$SRC" "$CKT/AGENTS.md" || exit 1
awk '{print} /^COMMITTED=1 PUBLISHING=0$/{print "kill -TERM $$"}' "$INSTALL" >"$CKT/clients/agents/install.sh" || exit 1
chmod +x "$CKT/clients/agents/install.sh" || exit 1
grep -qF 'kill -TERM $$' "$CKT/clients/agents/install.sh" && ok "commit transition: TERM injected right after COMMITTED=1" \
  || bad "commit transition: TERM injected right after COMMITTED=1"
HOME="$CTH" "$CKT/clients/agents/install.sh" >"$CTH.out" 2>&1; rc=$?
check "commit transition TERM: exit 0 (committed success not reported as failure)" "$rc" 0
cmp -s "$CTH/.agents/AGENTS.md" "$SRC" && ok "commit transition TERM: stable in place" || bad "commit transition TERM: stable in place"
check "commit transition TERM: marker in place" "$(cat "$CTH/.agents/.AGENTS.md.braind-agents")" "$SRC_DIGEST"
[ -z "$(find "$CTH" -name '.braind-rollback-*' -print -quit)" ] && ok "commit transition TERM: replicas cleaned up" || bad "commit transition TERM: replicas cleaned up"

echo "---"; echo "pass=$PASS fail=$FAIL"
[ "$FAIL" = 0 ]

