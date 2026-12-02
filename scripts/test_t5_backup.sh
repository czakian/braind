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
echo "PASS test_t5_backup"
