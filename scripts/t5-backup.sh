#!/usr/bin/env bash
# t5-backup.sh — the T5 restorable set (plan/braind-next item 51, T5a):
# the installed binaries and their install markers, daemon config
# (pre-[grpc] included), the BRAIND.md philosophy file, the systemd units,
# and every harness registration state, captured before any T5 flip and
# byte-restorable for rollback. Restore checks every backup copy before it
# writes, and replaces each file by rename, so a running binary can be
# rolled back.
#
#   scripts/t5-backup.sh capture <dest-dir>
#   scripts/t5-backup.sh verify  <dest-dir>   # manifest vs current files
#   T5_RESTORE_OK=1 scripts/t5-backup.sh restore <dest-dir>
#
# Two kinds of rows (manifest.tsv):
#   file   — byte-copied; restore puts the bytes and the mode back
#            (a source ABSENT at capture is removed again at restore).
#   absent-registration — the claude user config was missing at capture:
#            evidence only, never a file row. Restore leaves any file
#            Claude created since untouched (it holds unrelated settings).
#   query  — read-only query output kept as evidence (muse / claude
#            registration listings). A query that FAILS at capture makes
#            capture and verify exit non-zero. Restore does NOT apply these:
#            re-registration is the harness CLI's own step, and the
#            printed note says so loudly. Nothing is silently skipped.
#   query-failed — the registration query failed at capture. verify fails,
#            and restore REFUSES the whole set before writing any path.
#
# Sources (override any of them to rehearse against scratch copies —
# scripts/test_t5_backup.sh does exactly that):
#   T5_BIN          installed binary        (default ~/.local/bin/braind)
#                   -> its directory also holds braind-decide, braind-prove-rs,
#                      braind-artifacts and the install markers
#   T5_HELPER       auth-headers helper     (default ~/.local/bin/braind-auth-headers)
#   BRAIND_HOME     daemon home             (default ~/.braind)
#                   -> config.toml + BRAIND.md (philosophy, docs/BRAIND.md)
#   T5_UNIT         systemd user unit       (default ~/.config/systemd/user/braind.service)
#                   -> braind-artifacts.service beside it
#   CODEX_HOME      codex home              (default ~/.codex) -> config.toml
#   AGY_CONFIG_DIR  agy config dir          (default ~/.gemini/config) -> mcp_config.json
#   PI_CODING_AGENT_DIR  pi agent dir       (default ~/.pi/agent) -> mcp.json
#   T5_CLAUDE_JSON  claude user config      (default ~/.claude.json) -> mcpServers excerpt (query)
#
# The daemon token ($BRAIND_HOME/token) is deliberately NOT captured:
# a rollback restores binary/config/registrations around the untouched
# live token (registrations read it from the home at connect time).
# Restore requires T5_RESTORE_OK=1 so it can never clobber live paths
# by accident; point the source overrides at scratch to rehearse.
set -euo pipefail

T5_BIN="${T5_BIN:-$HOME/.local/bin/braind}"
T5_HELPER="${T5_HELPER:-$HOME/.local/bin/braind-auth-headers}"
BRAIND_HOME_DIR="${BRAIND_HOME:-$HOME/.braind}"
T5_UNIT="${T5_UNIT:-$HOME/.config/systemd/user/braind.service}"
CODEX_CFG="${CODEX_HOME:-$HOME/.codex}/config.toml"
AGY_CFG="${AGY_CONFIG_DIR:-$HOME/.gemini/config}/mcp_config.json"
T5_CLAUDE_JSON="${T5_CLAUDE_JSON:-$HOME/.claude.json}"
PI_DIR="${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}"
case "$PI_DIR" in
  '~') PI_DIR="$HOME" ;;
  '~/'*) PI_DIR="$HOME/${PI_DIR:2}" ;;
esac
BIN_DIR="$(dirname "$T5_BIN")"
BIN_NAME="$(basename "$T5_BIN")"
RESTORE_TMP=""
trap '[ -z "$RESTORE_TMP" ] || rm -f "$RESTORE_TMP"' EXIT

die() { echo "t5-backup: $*" >&2; exit 1; }
sha() { sha256sum "$1" | cut -d' ' -f1; }
mode() { stat -c '%a' "$1"; }

# file rows: label <tab> source <tab> backup-relative-name
file_rows() {
  printf 'binary\t%s\tbinary\n' "$T5_BIN"
  printf 'auth-helper\t%s\tauth-helper\n' "$T5_HELPER"
  printf 'daemon-config\t%s\tdaemon-config.toml\n' "$BRAIND_HOME_DIR/config.toml"
  printf 'philosophy\t%s\tBRAIND.md\n' "$BRAIND_HOME_DIR/BRAIND.md"
  printf 'systemd-unit\t%s\tunit.service\n' "$T5_UNIT"
  printf 'codex-registration\t%s\tcodex-config.toml\n' "$CODEX_CFG"
  printf 'agy-registration\t%s\tagy-mcp_config.json\n' "$AGY_CFG"
  printf 'pi-registration\t%s\tpi-mcp.json\n' "$PI_DIR/mcp.json"
  printf 'binary-marker\t%s\tbinary.marker\n' "$BIN_DIR/.$BIN_NAME.braind-v1"
  printf 'auth-helper-marker\t%s\tauth-helper.marker\n' "$BIN_DIR/.$BIN_NAME-auth-headers.braind-v1-helper"
  local server
  for server in braind-decide braind-prove-rs braind-artifacts; do
    printf '%s-binary\t%s\t%s\n' "$server" "$BIN_DIR/$server" "$server"
    printf '%s-marker\t%s\t%s.marker\n' "$server" "$BIN_DIR/.$server.braind-v1" "$server"
  done
  printf 'artifacts-unit\t%s\tartifacts-unit.service\n' "$(dirname "$T5_UNIT")/braind-artifacts.service"
}

# Replace <destination> with <copy> through a temporary file in its own
# directory: a rename succeeds over a running binary and never leaves a
# half-written file. A symlinked destination keeps its link.
put_file() { # <copy> <destination> <mode> <sha> <label>
  local target="$2"
  [ -L "$target" ] && target="$(readlink -m "$target")"
  mkdir -p "$(dirname "$target")"
  RESTORE_TMP="$(mktemp "$(dirname "$target")/.t5-restore.XXXXXX")"
  cp -p "$1" "$RESTORE_TMP"
  chmod "$3" "$RESTORE_TMP"
  [ "$(sha "$RESTORE_TMP")" = "$4" ] || die "restore of $5 did not copy byte-identical; $2 is unchanged"
  mv -f "$RESTORE_TMP" "$target"
  RESTORE_TMP=""
}

capture() {
  local dest="$1"
  [ -e "$dest" ] && die "destination $dest already exists — pick a fresh dir (a backup set is never overwritten)"
  mkdir -p "$dest/files" "$dest/query"
  local manifest="$dest/manifest.tsv"
  : >"$manifest"
  local label src name
  while IFS=$'\t' read -r label src name; do
    if [ -f "$src" ]; then
      cp -p "$src" "$dest/files/$name"
      printf 'file\t%s\t%s\t%s\t%s\t%s\n' "$label" "$src" "$name" "$(sha "$src")" "$(mode "$src")" >>"$manifest"
      echo "  captured file  $label  ($src)"
    elif [ -e "$src" ]; then
      die "$label source $src exists but is not a regular file — refusing to guess"
    else
      printf 'absent\t%s\t%s\t-\t-\t-\n' "$label" "$src" >>"$manifest"
      echo "  absent         $label  ($src)"
    fi
  done <<EOF
$(file_rows)
EOF
  # Query rows: harness registration listings (evidence, not applied).
  # A failed required query is recorded and diagnosed, the rest of the
  # set is still captured, and capture then exits non-zero: a set with
  # no registration snapshot must never look like a usable backup.
  local query_failed=0 qerr
  if command -v muse >/dev/null 2>&1; then
    if qerr="$(muse mcp list --user --json 2>&1 >"$dest/query/muse-mcp-list.json")"; then
      printf 'query\tmuse-registration\tmuse mcp list --user --json\tmuse-mcp-list.json\t%s\t-\n' "$(sha "$dest/query/muse-mcp-list.json")" >>"$manifest"
      echo "  captured query muse-registration"
    else
      rm -f "$dest/query/muse-mcp-list.json"
      printf 'query-failed\tmuse-registration\tmuse mcp list --user --json\t-\t-\t-\n' >>"$manifest"
      echo "  QUERY FAILED   muse-registration (recorded in the manifest, not hidden): $qerr" >&2
      query_failed=1
    fi
  else
    printf 'absent\tmuse-registration\tmuse CLI not on PATH\t-\t-\t-\n' >>"$manifest"
    echo "  absent         muse-registration (no muse CLI)"
  fi
  if [ -f "$T5_CLAUDE_JSON" ]; then
    python3 - "$T5_CLAUDE_JSON" >"$dest/query/claude-mcpServers.json" <<'PY' \
      || die "cannot excerpt mcpServers from $T5_CLAUDE_JSON"
import json, sys
with open(sys.argv[1]) as f:
    doc = json.load(f)
print(json.dumps(doc.get("mcpServers", {}), indent=2, sort_keys=True))
PY
    printf 'query\tclaude-registration\t%s mcpServers excerpt\tclaude-mcpServers.json\t%s\t-\n' "$T5_CLAUDE_JSON" "$(sha "$dest/query/claude-mcpServers.json")" >>"$manifest"
    echo "  captured query claude-registration (mcpServers excerpt of $T5_CLAUDE_JSON)"
  else
    # Registration evidence only: the config is not a restorable file
    # row (the mcpServers excerpt is all we track), so rollback must
    # never rm a file Claude creates later with unrelated settings.
    printf 'absent-registration\tclaude-registration\t%s\t-\t-\t-\n' "$T5_CLAUDE_JSON" >>"$manifest"
    echo "  absent         claude-registration ($T5_CLAUDE_JSON; evidence only, never removed at restore)"
  fi
  [ "$query_failed" = 0 ] || die "a required registration query failed (see QUERY FAILED above); $dest is NOT a usable backup set — fix the harness CLI and capture into a fresh dir"
  echo "t5-backup: set captured in $dest (manifest: $manifest)"
}

verify() {
  local dest="$1" manifest="$1/manifest.tsv" bad=0
  [ -f "$manifest" ] || die "no manifest at $manifest"
  local kind label src name sum m rest
  while IFS=$'\t' read -r kind label src name sum m rest; do
    case "$kind" in
      file)
        if [ ! -f "$src" ]; then echo "  MISSING $label ($src)"; bad=1
        elif [ "$(sha "$src")" != "$sum" ]; then echo "  DIFF    $label ($src)"; bad=1
        else echo "  same    $label"; fi ;;
      absent-registration) echo "  noted   $label (no registration at capture: $src)" ;;
      absent)
        # An absent row whose source is now a file is a state change,
        # unless the row recorded a non-path source (a CLI listing).
        case "$src" in /*)
          if [ -e "$src" ]; then echo "  NOW-EXISTS $label ($src was absent)"; bad=1
          else echo "  same    $label (absent)"; fi ;;
          *) echo "  noted   $label (was: $src)" ;;
        esac ;;
      query) echo "  noted   $label (query evidence in query/$name — re-run the query to compare)" ;;
      query-failed) echo "  QUERY-FAILED $label (registration was not captured; this set is not usable)"; bad=1 ;;
      *) die "unknown manifest row kind: $kind" ;;
    esac
  done <"$manifest"
  [ "$bad" = 0 ] && echo "t5-backup: verify OK — every file row matches the captured set" \
    || die "verify found differences (above)"
}

restore() {
  local dest="$1" manifest="$1/manifest.tsv"
  [ "${T5_RESTORE_OK:-}" = 1 ] || die "restore writes live paths; set T5_RESTORE_OK=1 to confirm (override the T5_* sources to rehearse on scratch)"
  [ -f "$manifest" ] || die "no manifest at $manifest"
  # Refuse a set without a registration snapshot BEFORE writing any path:
  # applying only the file rows would leave a partially rolled-back install
  # that looks finished.
  local failed
  failed="$(awk -F'\t' '$1=="query-failed"{printf "%s ", $2}' "$manifest")"
  [ -z "$failed" ] || die "$dest is NOT a usable backup set: the registration query failed at capture ($failed) so no registration snapshot exists; nothing was restored. Fix the harness CLI and capture a fresh set"
  local kind label src name sum m rest
  # Check the whole set before the first write, for the same reason.
  while IFS=$'\t' read -r kind label src name sum m rest; do
    [ "$kind" = file ] || continue
    [ "$(sha "$dest/files/$name")" = "$sum" ] \
      || die "backup copy of $label is corrupt or missing (sha mismatch); nothing was restored"
    [ ! -d "$src" ] || die "$label destination $src is a directory; nothing was restored"
  done <"$manifest"
  while IFS=$'\t' read -r kind label src name sum m rest; do
    case "$kind" in
      file)
        put_file "$dest/files/$name" "$src" "$m" "$sum" "$label"
        echo "  restored $label -> $src" ;;
      absent-registration)
        echo "  NOT APPLIED $label: no registration existed at capture ($src); the file is left untouched — Claude owns it" ;;
      absent)
        case "$src" in /*)
          # A pre-fix manifest recorded the absent Claude config as a
          # generic absent row; it is registration evidence, never ours to rm.
          if [ "$label" = claude-registration ]; then
            echo "  NOT APPLIED $label: no registration existed at capture ($src); the file is left untouched — Claude owns it"
          elif [ -e "$src" ]; then rm -f "$src"; echo "  removed  $label ($src was absent at capture)"; fi ;;
          *) echo "  noted    $label (was: $src)" ;;
        esac ;;
      query)
        echo "  NOT APPLIED $label: registration evidence only (query/$name). Re-register with the harness CLI; the captured output is the target state." ;;
      query-failed) die "query-failed row for $label reached the apply loop (pre-scan bug)" ;;
      *) die "unknown manifest row kind: $kind" ;;
    esac
  done <"$manifest"
  echo "t5-backup: restore complete (file rows byte-identical; query rows need their harness CLI)"
}

case "${1:-}" in
  capture|verify|restore)
    [ $# -eq 2 ] || die "usage: t5-backup.sh $1 <dest-dir>"
    "$1" "$2" ;;
  *) sed -n '2,47p' "$0" >&2; exit 2 ;;
esac
