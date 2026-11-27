#!/usr/bin/env bash
# Scratch-HOME proofs for clients/agents/install.sh. Never touches the
# real HOME: every run overrides HOME to a fresh mktemp directory.
#   clients/agents/test_install.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL="$ROOT/install.sh"
SRC="$ROOT/../../AGENTS.md"
PASS=0 FAIL=0
ok()   { PASS=$((PASS+1)); echo "ok   - $1"; }
bad()  { FAIL=$((FAIL+1)); echo "FAIL - $1" >&2; }
check(){ if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got [$2] want [$3])"; fi; }

run_in() { # run_in <home> [args...] -> echoes exit code, output to $home.out
  local home="$1"; shift
  HOME="$home" "$INSTALL" "$@" >"$home.out" 2>&1; echo $?
}
links_ok() { # links_ok <home> -> 0 iff all three links point at the stable file
  local home="$1" stable="$1/.agents/AGENTS.md" p
  for p in ".claude/CLAUDE.md" ".codex/AGENTS.md" ".gemini/config/AGENTS.md"; do
    [ -L "$home/$p" ] && [ "$(readlink "$home/$p")" = "$stable" ] || return 1
  done
}

# --- fresh install + idempotent rerun ---------------------------------------
H="$(mktemp -d)"
check "fresh: exit 0" "$(run_in "$H")" 0
cmp -s "$H/.agents/AGENTS.md" "$SRC" && ok "fresh: stable byte-identical" || bad "fresh: stable byte-identical"
links_ok "$H" && ok "fresh: three symlinks" || bad "fresh: three symlinks"
[ -f "$H/.agents/.AGENTS.md.braind-agents" ] && ok "fresh: marker written" || bad "fresh: marker written"
check "rerun: exit 0" "$(run_in "$H")" 0
cmp -s "$H/.agents/AGENTS.md" "$SRC" && ok "rerun: stable unchanged" || bad "rerun: stable unchanged"
[ ! -e "$H/.agents/AGENTS.md.bak-braind" ] && ok "rerun: no backup on no-op" || bad "rerun: no backup on no-op"

# --- existing correct layout is adopted --------------------------------------
H2="$(mktemp -d)"; mkdir -p "$H2/.agents" "$H2/.claude" "$H2/.codex" "$H2/.gemini/config"
cp "$SRC" "$H2/.agents/AGENTS.md"
for p in ".claude/CLAUDE.md" ".codex/AGENTS.md" ".gemini/config/AGENTS.md"; do ln -s "$H2/.agents/AGENTS.md" "$H2/$p"; done
check "adopt: exit 0 without marker" "$(run_in "$H2")" 0
links_ok "$H2" && ok "adopt: links kept" || bad "adopt: links kept"

# --- edited unmanaged stable: refused, then --replace + backup ---------------
H3="$(mktemp -d)"; mkdir -p "$H3/.agents"; echo "my own instructions" >"$H3/.agents/AGENTS.md"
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
H4="$(mktemp -d)"; mkdir -p "$H4/.codex" "$H4/.claude"
echo other >"$H4/other.md"; ln -s "$H4/other.md" "$H4/.codex/AGENTS.md"
rc="$(run_in "$H4")"; check "wrong symlink: refused" "$rc" 1
[ ! -e "$H4/.agents/AGENTS.md" ] && ok "wrong symlink: preflight wrote nothing" || bad "wrong symlink: preflight wrote nothing"
rc="$(run_in "$H4" --replace)"; check "wrong symlink --replace: exit 0" "$rc" 0
links_ok "$H4" && ok "wrong symlink --replace: repointed" || bad "wrong symlink --replace: repointed"
rm "$H4/.claude/CLAUDE.md"; echo "claude local" >"$H4/.claude/CLAUDE.md"
rc="$(run_in "$H4")"; check "regular file at link: refused" "$rc" 1
rc="$(run_in "$H4" --replace)"; check "regular file --replace: exit 0" "$rc" 0
check "regular file --replace: backed up" "$(cat "$H4/.claude/CLAUDE.md.bak-braind")" "claude local"
links_ok "$H4" && ok "regular file --replace: linked" || bad "regular file --replace: linked"

# --- dry-run writes nothing -----------------------------------------------------
H5="$(mktemp -d)"
rc="$(run_in "$H5" --dry-run)"; check "dry-run: exit 0" "$rc" 0
[ -z "$(find "$H5" -mindepth 1 -print -quit)" ] && ok "dry-run: home still empty" || bad "dry-run: home still empty"

# --- uninstall: owned links + pristine stable go; edited stable stays ---------
H6="$(mktemp -d)"; run_in "$H6" >/dev/null
echo foreign >"$H6/foreign.md"; rm "$H6/.codex/AGENTS.md"; ln -s "$H6/foreign.md" "$H6/.codex/AGENTS.md"
rc="$(run_in "$H6" --uninstall --dry-run)"; check "uninstall dry-run: exit 0" "$rc" 0
links_ok "$H6" || ok "uninstall dry-run: foreign link counts as not-ours"
[ -L "$H6/.claude/CLAUDE.md" ] && ok "uninstall dry-run: nothing removed" || bad "uninstall dry-run: nothing removed"
rc="$(run_in "$H6" --uninstall)"; check "uninstall: exit 0" "$rc" 0
[ ! -e "$H6/.claude/CLAUDE.md" ] && [ ! -L "$H6/.claude/CLAUDE.md" ] && ok "uninstall: owned link removed" || bad "uninstall: owned link removed"
[ -L "$H6/.codex/AGENTS.md" ] && ok "uninstall: foreign link kept" || bad "uninstall: foreign link kept"
[ ! -e "$H6/.agents/AGENTS.md" ] && ok "uninstall: pristine stable removed" || bad "uninstall: pristine stable removed"
H7="$(mktemp -d)"; run_in "$H7" >/dev/null; echo "user edit" >>"$H7/.agents/AGENTS.md"
rc="$(run_in "$H7" --uninstall)"; check "uninstall edited: exit 0" "$rc" 0
[ -f "$H7/.agents/AGENTS.md" ] && ok "uninstall edited: stable kept" || bad "uninstall edited: stable kept"
[ ! -L "$H7/.claude/CLAUDE.md" ] && ok "uninstall edited: links still removed" || bad "uninstall edited: links still removed"

# --- managed update: a new source replaces an old install without --replace ---
H8="$(mktemp -d)"; run_in "$H8" >/dev/null
NEWSRC="$(mktemp)"; { cat "$SRC"; echo "<!-- v2 -->"; } >"$NEWSRC"
rc="$(HOME="$H8" "$INSTALL" --source "$NEWSRC" >/dev/null 2>&1; echo $?)"
check "managed update: exit 0 without --replace" "$rc" 0
cmp -s "$H8/.agents/AGENTS.md" "$NEWSRC" && ok "managed update: new bytes in place" || bad "managed update: new bytes in place"

echo "---"; echo "pass=$PASS fail=$FAIL"
[ "$FAIL" = 0 ]
