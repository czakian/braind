#!/usr/bin/env bash
# test_t5_backup.sh — scratch drill for scripts/t5-backup.sh (T5a,
# plan/braind-next item 51): capture a fake installed set, corrupt /
# delete / create-vs-absent every member, restore, and prove every
# byte (and mode) is back. Touches only a mktemp tree; live paths are
# never read or written (every source is overridden into scratch, and
# `muse` is a scratch stub on PATH).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRATCH="$(mktemp -d)"
trap 'rm -rf "$SCRATCH"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
ok() { echo "  ok  $*"; }

# Scratch "installed" tree.
mkdir -p "$SCRATCH/bin" "$SCRATCH/home" "$SCRATCH/unit" "$SCRATCH/codex" \
         "$SCRATCH/agy" "$SCRATCH/pi" "$SCRATCH/userhome" "$SCRATCH/stubbin"
printf 'FAKE-BINARY-v1\n' >"$SCRATCH/bin/braind"; chmod 755 "$SCRATCH/bin/braind"
printf '#!/bin/sh\necho helper\n' >"$SCRATCH/bin/helper"; chmod 700 "$SCRATCH/bin/helper"
printf '[daemon]\nport = 27246\n' >"$SCRATCH/home/config.toml"
printf 'philosophy bytes\n' >"$SCRATCH/home/BRAIND.md"
printf 'TOKEN-NEVER-CAPTURED\n' >"$SCRATCH/home/token"
printf '[Unit]\nX=1\n' >"$SCRATCH/unit/braind.service"
printf '[mcp_servers.brains]\nargs = ["connect"]\n' >"$SCRATCH/codex/config.toml"
printf '{"mcpServers":{"brains":{"command":"braind","args":["connect"]}}}\n' >"$SCRATCH/agy/mcp_config.json"
python3 -c 'import json,sys; json.dump({"mcpServers":{"brains":{"type":"http"}},"unrelated":True}, open(sys.argv[1],"w"))' "$SCRATCH/claude.json"
# One member absent at capture (no agy config dir file removal below —
# the daemon config is present; make the helper of a second set absent
# via T5_HELPER on the verify-only absent check instead): remove unit.
rm "$SCRATCH/unit/braind.service"

cat >"$SCRATCH/stubbin/muse" <<'EOF'
#!/bin/sh
[ "$1 $2 $3 $4" = "mcp list --user --json" ] || exit 3
printf '{"servers":[{"name":"brains","command":"braind","args":["connect"]}]}\n'
EOF
chmod +x "$SCRATCH/stubbin/muse"

export PATH="$SCRATCH/stubbin:$PATH"
export T5_BIN="$SCRATCH/bin/braind" T5_HELPER="$SCRATCH/bin/helper" \
       BRAIND_HOME="$SCRATCH/home" T5_UNIT="$SCRATCH/unit/braind.service" \
       CODEX_HOME="$SCRATCH/codex" AGY_CONFIG_DIR="$SCRATCH/agy" \
       T5_CLAUDE_JSON="$SCRATCH/claude.json" PI_CODING_AGENT_DIR="$SCRATCH/pi" \
       HOME="$SCRATCH/userhome"

BK="$SCRATCH/backup"
bash "$HERE/t5-backup.sh" capture "$BK" >/dev/null || fail "capture"
ok "capture"
grep -q "TOKEN-NEVER-CAPTURED" -r "$BK" && fail "token leaked into the backup set"
ok "token not captured"
grep -q $'^absent\tsystemd-unit\t' "$BK/manifest.tsv" || fail "absent unit not recorded"
grep -q $'^query\tmuse-registration\t' "$BK/manifest.tsv" || fail "muse query row missing"
grep -q $'^query\tclaude-registration\t' "$BK/manifest.tsv" || fail "claude query row missing"
grep -q '"brains"' "$BK/query/claude-mcpServers.json" || fail "claude excerpt wrong"
grep -q 'unrelated' "$BK/query/claude-mcpServers.json" && fail "excerpt captured more than mcpServers"
ok "manifest rows (file/absent/query) + claude excerpt scoped to mcpServers"
bash "$HERE/t5-backup.sh" capture "$BK" 2>/dev/null && fail "second capture overwrote the set"
ok "capture refuses an existing destination"

# Corrupt everything: change bytes+mode, delete one, create the absent one.
printf 'CORRUPT\n' >"$SCRATCH/bin/braind"; chmod 644 "$SCRATCH/bin/braind"
printf 'CORRUPT\n' >"$SCRATCH/home/config.toml"
rm "$SCRATCH/codex/config.toml"
printf 'now I exist\n' >"$SCRATCH/unit/braind.service"
bash "$HERE/t5-backup.sh" verify "$BK" >/dev/null 2>&1 && fail "verify passed on a corrupted tree"
ok "verify detects corruption"

bash "$HERE/t5-backup.sh" restore "$BK" 2>/dev/null && fail "restore ran without T5_RESTORE_OK"
ok "restore refuses without T5_RESTORE_OK=1"
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK" >"$SCRATCH/restore.log" || fail "restore"
grep -q "NOT APPLIED muse-registration" "$SCRATCH/restore.log" || fail "query rows not loudly unapplied"
grep -q "NOT APPLIED claude-registration" "$SCRATCH/restore.log" || fail "claude query row not loudly unapplied"
[ "$(cat "$SCRATCH/bin/braind")" = "FAKE-BINARY-v1" ] || fail "binary bytes not restored"
[ "$(stat -c %a "$SCRATCH/bin/braind")" = 755 ] || fail "binary mode not restored"
[ "$(stat -c %a "$SCRATCH/bin/helper")" = 700 ] || fail "helper mode drifted"
[ -f "$SCRATCH/codex/config.toml" ] || fail "deleted codex config not restored"
[ ! -e "$SCRATCH/unit/braind.service" ] || fail "absent-at-capture unit not removed"
bash "$HERE/t5-backup.sh" verify "$BK" >/dev/null || fail "verify after restore"
ok "restore: bytes + modes back, deleted recreated, absent removed, verify green"

# F13: a Claude user config absent at capture is registration evidence,
# never a file to delete. Claude creates it later with unrelated
# settings; rollback must leave those settings alone.
BK2="$SCRATCH/backup-claude-absent"
CJ="$SCRATCH/claude-later.json"
T5_CLAUDE_JSON="$CJ" bash "$HERE/t5-backup.sh" capture "$BK2" >/dev/null || fail "capture with absent claude config"
printf '{"unrelated":{"keep":"me"}}\n' >"$CJ"
T5_CLAUDE_JSON="$CJ" bash "$HERE/t5-backup.sh" verify "$BK2" >/dev/null 2>&1 \
  || fail "verify must tolerate a claude config created after capture (registration is evidence, not a file row)"
T5_RESTORE_OK=1 T5_CLAUDE_JSON="$CJ" bash "$HERE/t5-backup.sh" restore "$BK2" >"$SCRATCH/restore2.log" \
  || fail "restore with absent claude config"
[ -f "$CJ" ] || fail "rollback deleted a Claude config created after capture"
grep -q '"keep"' "$CJ" || fail "Claude config settings not preserved across rollback"
grep -q "NOT APPLIED claude-registration" "$SCRATCH/restore2.log" || fail "absent claude registration not loudly unapplied"
ok "absent claude config is registration evidence: rollback never deletes the later file"
# A manifest written before the fix (generic absent row) must not delete it either.
BK2L="$SCRATCH/backup-claude-legacy"
mkdir -p "$BK2L/files"
printf 'absent\tclaude-registration\t%s\t-\t-\t-\n' "$CJ" >"$BK2L/manifest.tsv"
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK2L" >/dev/null || fail "restore of legacy claude absent row"
[ -f "$CJ" ] || fail "legacy generic absent row deleted the Claude config"
ok "legacy absent claude-registration rows never delete the file"

# F14: a failing muse registration query fails capture and verify loudly
# (diagnostic kept), and a set captured while muse fails is never "OK".
mkdir -p "$SCRATCH/failbin"
cat >"$SCRATCH/failbin/muse" <<'EOF'
#!/bin/sh
echo "muse: boom (stub failure)" >&2
exit 7
EOF
chmod +x "$SCRATCH/failbin/muse"
BK3="$SCRATCH/backup-muse-fails"
PATH="$SCRATCH/failbin:$PATH" bash "$HERE/t5-backup.sh" capture "$BK3" >"$SCRATCH/cap3.out" 2>"$SCRATCH/cap3.err" \
  && fail "capture exited 0 although the muse registration query failed"
grep -q $'^query-failed\tmuse-registration\t' "$BK3/manifest.tsv" || fail "query-failed row (diagnostic) not kept"
grep -q "boom" "$SCRATCH/cap3.err" || fail "muse failure output not retained as diagnostic"
ok "capture fails non-zero when the muse registration query fails, diagnostic kept"
bash "$HERE/t5-backup.sh" verify "$BK3" >/dev/null 2>&1 \
  && fail "verify exited 0 on a set whose registration query failed"
ok "verify fails non-zero on a query-failed row"

# F14 follow-up (codex review a90eab2 P2): restore must REFUSE a set that
# carries a query-failed row, before writing any path and without invoking
# any registration CLI. Drift every target first so a partial apply would
# be visible, then hash the whole scratch install before/after.
CALLS="$SCRATCH/registration-calls.log"
for cli in claude codex agy; do
  printf '#!/bin/sh\necho "%s $*" >>"%s"\nexit 0\n' "$cli" "$CALLS" >"$SCRATCH/failbin/$cli"
  chmod +x "$SCRATCH/failbin/$cli"
done
cat >"$SCRATCH/failbin/muse" <<EOF
#!/bin/sh
echo "muse \$*" >>"$CALLS"
echo "muse: boom (stub failure)" >&2
exit 7
EOF
chmod +x "$SCRATCH/failbin/muse"
BK4="$SCRATCH/backup-muse-fails-restore"
PATH="$SCRATCH/failbin:$PATH" bash "$HERE/t5-backup.sh" capture "$BK4" >/dev/null 2>&1 \
  && fail "capture exited 0 although the muse registration query failed"
: >"$CALLS"   # only calls made by restore count
printf 'DRIFTED\n' >"$SCRATCH/bin/braind"; chmod 644 "$SCRATCH/bin/braind"
printf 'DRIFTED\n' >"$SCRATCH/home/config.toml"
rm -f "$SCRATCH/codex/config.toml"
printf 'now I exist\n' >"$SCRATCH/unit/braind.service"
tree_hash() {
  local f
  for f in bin/braind bin/helper home/config.toml home/BRAIND.md unit/braind.service \
           codex/config.toml agy/mcp_config.json claude.json pi/mcp.json; do
    if [ -e "$SCRATCH/$f" ]; then
      printf '%s %s %s\n' "$f" "$(sha256sum <"$SCRATCH/$f" | cut -d' ' -f1)" "$(stat -c %a "$SCRATCH/$f")"
    else
      printf '%s ABSENT\n' "$f"
    fi
  done
}
BEFORE="$(tree_hash)"
rc=0
PATH="$SCRATCH/failbin:$PATH" T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK4" \
  >"$SCRATCH/rst4.out" 2>"$SCRATCH/rst4.err" || rc=$?
[ "$rc" -ne 0 ] || fail "restore exited 0 on a set with a query-failed row"
grep -q "NOT a usable backup set" "$SCRATCH/rst4.err" || fail "restore refusal lacks the 'NOT a usable backup set' message"
[ "$BEFORE" = "$(tree_hash)" ] || fail "restore wrote paths before refusing a query-failed set"
[ ! -s "$CALLS" ] || fail "restore invoked a registration command: $(cat "$CALLS")"
ok "restore refuses a query-failed set non-zero, writes nothing, invokes no registration CLI"
# Everything install.sh places beside the binary and unit comes back, and so
# does Pi's registration.
rm -f "$SCRATCH/bin/braind"; printf 'FAKE-BINARY-v1\n' >"$SCRATCH/bin/braind"; chmod 755 "$SCRATCH/bin/braind"
INSTALLED="bin/braind-decide bin/braind-prove-rs bin/braind-artifacts
  bin/.braind.braind-v1 bin/.braind-auth-headers.braind-v1-helper
  bin/.braind-decide.braind-v1 bin/.braind-prove-rs.braind-v1 bin/.braind-artifacts.braind-v1
  unit/braind-artifacts.service pi/mcp.json"
for f in $INSTALLED; do printf 'v1 %s\n' "$f" >"$SCRATCH/$f"; done
BK5="$SCRATCH/backup-installed-set"
bash "$HERE/t5-backup.sh" capture "$BK5" >/dev/null || fail "capture of the installed set"
for f in $INSTALLED; do printf 'CORRUPT\n' >"$SCRATCH/$f"; done
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK5" >/dev/null || fail "restore of the installed set"
for f in $INSTALLED; do
  [ "$(cat "$SCRATCH/$f")" = "v1 $f" ] || fail "$f not captured and restored"
done
ok "restore covers Pi config, standalone MCP binaries, their markers and the artifacts unit"

# Every backup copy is checked before the first write.
BK6="$SCRATCH/backup-one-bad-copy"
bash "$HERE/t5-backup.sh" capture "$BK6" >/dev/null || fail "capture before damaging a copy"
printf 'bit rot\n' >>"$BK6/files/agy-mcp_config.json"
printf 'DRIFTED\n' >"$SCRATCH/bin/braind"
printf 'DRIFTED\n' >"$SCRATCH/home/config.toml"
BEFORE="$(tree_hash)"
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK6" >/dev/null 2>"$SCRATCH/rst6.err" \
  && fail "restore accepted a damaged backup copy"
grep -q "corrupt" "$SCRATCH/rst6.err" || fail "damaged copy not reported: $(cat "$SCRATCH/rst6.err")"
[ "$BEFORE" = "$(tree_hash)" ] || fail "restore wrote paths before finding a damaged copy"
ok "restore verifies every backup copy before writing any path"

# A running binary is replaced, not written into.
cp "$(command -v bash)" "$SCRATCH/bin/braind"; chmod 755 "$SCRATCH/bin/braind"
BK7="$SCRATCH/backup-running-binary"
bash "$HERE/t5-backup.sh" capture "$BK7" >/dev/null || fail "capture of a real binary"
"$SCRATCH/bin/braind" -c 'while :; do sleep 0.2; done' &
RUNNING=$!
for _ in $(seq 50); do
  [ "$(readlink "/proc/$RUNNING/exe")" = "$SCRATCH/bin/braind" ] && break
  sleep 0.1
done
rc=0
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK7" >/dev/null 2>"$SCRATCH/rst7.err" || rc=$?
kill "$RUNNING" 2>/dev/null; wait "$RUNNING" 2>/dev/null || true
[ "$rc" = 0 ] || fail "restore over a running binary: $(cat "$SCRATCH/rst7.err")"
bash "$HERE/t5-backup.sh" verify "$BK7" >/dev/null || fail "verify after replacing a running binary"
[ -z "$(find "$SCRATCH" -name '.t5-restore.*')" ] || fail "restore left temporary files behind"
ok "restore replaces a running binary"

# A symlinked config stays a symlink and its target gets the bytes.
mv "$SCRATCH/codex/config.toml" "$SCRATCH/userhome/dotfile.toml" 2>/dev/null \
  || printf 'model = "x"\n' >"$SCRATCH/userhome/dotfile.toml"
ln -s "$SCRATCH/userhome/dotfile.toml" "$SCRATCH/codex/config.toml"
BK8="$SCRATCH/backup-symlinked-config"
bash "$HERE/t5-backup.sh" capture "$BK8" >/dev/null || fail "capture through a symlink"
printf 'DRIFTED\n' >"$SCRATCH/userhome/dotfile.toml"
T5_RESTORE_OK=1 bash "$HERE/t5-backup.sh" restore "$BK8" >/dev/null || fail "restore through a symlink"
[ -L "$SCRATCH/codex/config.toml" ] || fail "restore replaced a symlinked config with a plain file"
bash "$HERE/t5-backup.sh" verify "$BK8" >/dev/null || fail "verify after restoring through a symlink"
ok "restore writes through a symlinked config"
echo "PASS test_t5_backup"
