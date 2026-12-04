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
         "$SCRATCH/agy" "$SCRATCH/repo/clients/claude-code" "$SCRATCH/stubbin"
printf 'FAKE-BINARY-v1\n' >"$SCRATCH/bin/braind"; chmod 755 "$SCRATCH/bin/braind"
printf '#!/bin/sh\necho helper\n' >"$SCRATCH/bin/helper"; chmod 700 "$SCRATCH/bin/helper"
printf '[daemon]\nport = 27246\n' >"$SCRATCH/home/config.toml"
printf 'philosophy bytes\n' >"$SCRATCH/home/BRAIND.md"
printf 'TOKEN-NEVER-CAPTURED\n' >"$SCRATCH/home/token"
printf '[Unit]\nX=1\n' >"$SCRATCH/unit/braind.service"
printf '[mcp_servers.brains]\nargs = ["connect"]\n' >"$SCRATCH/codex/config.toml"
printf '{"mcpServers":{"brains":{"command":"braind","args":["connect"]}}}\n' >"$SCRATCH/agy/mcp_config.json"
python3 -c 'import json,sys; json.dump({"mcpServers":{"brains":{"type":"http"}},"unrelated":True}, open(sys.argv[1],"w"))' "$SCRATCH/claude.json"
printf '{"mcpServers":{"brains":{"type":"http","url":"http://127.0.0.1:27246/mcp"}}}\n' \
  >"$SCRATCH/repo/clients/claude-code/.mcp.json"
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
       T5_CLAUDE_JSON="$SCRATCH/claude.json" BRAIND_REPO="$SCRATCH/repo"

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
           codex/config.toml agy/mcp_config.json claude.json repo/clients/claude-code/.mcp.json; do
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
echo "PASS test_t5_backup"
