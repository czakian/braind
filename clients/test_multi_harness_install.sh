#!/usr/bin/env bash
# Committed scratch-HOME regression suite for multi-harness MCP registration,
# Lean 4 opt-out propagation, client-file conflict preservation, and
# --client-only transport checks in install.sh. Never touches real HOME.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/.." && pwd)"
INSTALL="$REPO/install.sh"
SCRATCH="$(mktemp -d)" || exit 1
trap 'rm -rf -- "$SCRATCH"' EXIT

PASS=0 FAIL=0
ok()       { PASS=$((PASS+1)); echo "ok   - $1"; }
bad()      { FAIL=$((FAIL+1)); echo "FAIL - $1" >&2; }
check()    { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (got [$2] want [$3])"; fi; }
check_ne() { if [ "$2" != "$3" ]; then ok "$1"; else bad "$1 (got [$2], wanted nonzero)"; fi; }
has()      { if grep -qF -- "$2" "$3" 2>/dev/null; then ok "$1"; else bad "$1 (missing [$2] in $3)"; fi; }
lacks()    { if grep -qF -- "$2" "$3" 2>/dev/null; then bad "$1 (unexpected [$2] in $3)"; else ok "$1"; fi; }

mkdir -p "$SCRATCH/target/release"
cat >"$SCRATCH/target/release/braind" <<'EOF'
#!/bin/sh
if [ -n "${BRAIN_BIN_LOG:-}" ]; then
  printf 'braind %s\n' "$*" >>"$BRAIN_BIN_LOG"
fi
exit 0
EOF
chmod +x "$SCRATCH/target/release/braind"

make_stubs() {
  local s="$1" log="$2"
  mkdir -p "$s"
  cat >"$s/cargo" <<EOF
#!/bin/sh
echo "cargo \$*" >>"$log"
exit 0
EOF
  cat >"$s/systemctl" <<EOF
#!/bin/sh
if [ "\${1:-}" = "--user" ] && [ "\${2:-}" = "show-environment" ] && [ -n "\${FAKE_SYSTEMD_HOME:-}" ]; then
  printf 'HOME=%s\n' "\$FAKE_SYSTEMD_HOME"
  exit 0
fi
exit 1
EOF
  cat >"$s/curl" <<'EOF'
#!/bin/sh
if [ "${FAKE_DAEMON_UP:-0}" = "1" ]; then
  exit 0
fi
exit 1
EOF
  printf '#!/bin/sh\nexit 0\n' >"$s/ss"
  printf '#!/bin/sh\nexit 0\n' >"$s/uvx"
  for h in claude codex agy; do
    cat >"$s/$h" <<EOF
#!/bin/sh
echo "$h \$*" >>"$log"
exit 0
EOF
  done
  cat >"$s/muse" <<EOF
#!/bin/sh
echo "muse \$*" >>"$log"
case "\$*" in *"mcp list"*)
  if [ -n "\${MUSE_LIST_JSON:-}" ]; then
    printf '%s\n' "\$MUSE_LIST_JSON"
  else
    printf '{"servers":[]}\n'
  fi
  ;;
esac
exit 0
EOF
  chmod +x "$s/"*
}

make_home_with_harnesses() {
  local h="$1" with_beam="${2:-1}"
  mkdir -p "$h/.claude/skills" "$h/.codex/skills" "$h/.gemini/config/skills" "$h/prefix/bin"
  if [ "$with_beam" = 1 ]; then
    mkdir -p "$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin"
    printf '#!/bin/sh\nexit 0\n' >"$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
    chmod +x "$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
  fi
}

# 1. Fresh 4-harness install registers brains + lean4 across all 4 CLIs.
H1="$SCRATCH/h1"; S1="$SCRATCH/s1"; L1="$SCRATCH/l1.log"
make_home_with_harnesses "$H1" 1; make_stubs "$S1" "$L1"
BH1="$H1/.braind"; P1="$H1/prefix"
BEAM1="$H1/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
rc="$(PATH="$S1:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$H1" \
  "$INSTALL" --home "$BH1" --prefix "$P1" --port 28999 >"$H1.out" 2>&1; echo $?)"
check "fresh 4-harness: exit 0" "$rc" 0
has "fresh 4-harness: claude brains" "claude mcp add -s user brains -e BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness claude" "$L1"
has "fresh 4-harness: claude lean4" "claude mcp add -s user lean4 -- $BEAM1" "$L1"
has "fresh 4-harness: codex brains" "codex mcp add brains --env BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness codex" "$L1"
has "fresh 4-harness: codex lean4" "codex mcp add lean4 -- $BEAM1" "$L1"
has "fresh 4-harness: agy brains" "agy mcp add --env BRAIND_HOME=$BH1 brains -- $P1/bin/braind shim --harness agy" "$L1"
has "fresh 4-harness: agy lean4" "agy mcp add lean4 -- $BEAM1" "$L1"
has "fresh 4-harness: muse brains" "muse mcp add brains --user -e BRAIND_HOME=$BH1 -- $P1/bin/braind connect" "$L1"
has "fresh 4-harness: muse lean4" "muse mcp add lean4 --user -- $BEAM1" "$L1"
has "fresh 4-harness: muse serena" "muse mcp add serena --user -- uvx --from git+https://github.com/oraios/serena serena start-mcp-server" "$L1"

# 2. Idempotent rerun including Muse [REDACTED] verified against settings.json.
H2="$SCRATCH/h2"; S2="$SCRATCH/s2"; L2="$SCRATCH/l2.log"
make_home_with_harnesses "$H2" 1; make_stubs "$S2" "$L2"
mkdir -p "$H2/.config/muse"
BH2="$H2/.braind"; P2="$H2/prefix"; BEAM2="$H2/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
cat >"$H2/.claude.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","claude"],"env":{"BRAIND_HOME":"$BH2"}},"lean4":{"command":"$BEAM2","args":[],"env":{}}}}
EOF
cat >"$H2/.codex/config.toml" <<EOF
[mcp_servers.brains]
command = "$P2/bin/braind"
args = ["shim", "--harness", "codex"]
[mcp_servers.brains.env]
BRAIND_HOME = "$BH2"

[mcp_servers.lean4]
command = "$BEAM2"
EOF
cat >"$H2/.gemini/config/mcp_config.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","agy"],"disabled":false,"env":{"BRAIND_HOME":"$BH2"}},"lean4":{"command":"$BEAM2","disabled":false}}}
EOF
cat >"$H2/.config/muse/settings.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","muse"],"env":{"BRAIND_HOME":"$BH2"}}}}
EOF
MUSE_OK="{\"servers\":[{\"name\":\"brains\",\"command\":\"$P2/bin/braind\",\"args\":[\"shim\",\"--harness\",\"muse\"],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}},{\"name\":\"lean4\",\"command\":\"$BEAM2\",\"args\":[],\"env\":{}},{\"name\":\"serena\",\"command\":\"uvx\",\"args\":[\"--from\",\"git+https://github.com/oraios/serena\",\"serena\",\"start-mcp-server\"],\"env\":{}}]}"
rc="$(MUSE_LIST_JSON="$MUSE_OK" PATH="$S2:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$H2" \
  "$INSTALL" --home "$BH2" --prefix "$P2" --port 28999 >"$H2.out" 2>&1; echo $?)"
check "idempotent 4-harness (redacted muse): exit 0" "$rc" 0
lacks "idempotent 4-harness: no mcp add calls" "mcp add" "$L2"
has "idempotent 4-harness: muse brains already registered" "muse: brains already registered" "$H2.out"

# 3. Conflict preflights (including Muse wrong BRAIND_HOME, redacted wrong home, null JSON entries).
for kind in claude_bad codex_disabled agy_env muse_lean4_bad muse_wrong_home muse_redacted_wrong claude_null_servers agy_null_row; do
  HC="$SCRATCH/hc_$kind"; SC="$SCRATCH/sc_$kind"; LC="$SCRATCH/lc_$kind.log"
  make_home_with_harnesses "$HC" 1; make_stubs "$SC" "$LC"
  BHC="$HC/.braind"; PC="$HC/prefix"; BEAMC="$HC/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
  MJSON='{"servers":[]}'
  case "$kind" in
    claude_bad)
      echo "{\"mcpServers\":{\"brains\":{\"command\":\"/other/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"$BHC\"}}}}" >"$HC/.claude.json" ;;
    codex_disabled)
      printf '[mcp_servers.lean4]\ncommand = "%s"\ndisabled = true\n' "$BEAMC" >"$HC/.codex/config.toml" ;;
    agy_env)
      echo "{\"mcpServers\":{\"brains\":{\"command\":\"$PC/bin/braind\",\"args\":[\"shim\",\"--harness\",\"agy\"],\"env\":{\"BRAIND_HOME\":\"/wrong\"}}}}" >"$HC/.gemini/config/mcp_config.json" ;;
    muse_lean4_bad)
      MJSON='{"servers":[{"name":"lean4","command":"/wrong/beam","args":[],"env":{}}]}' ;;
    muse_wrong_home)
      MJSON="{\"servers\":[{\"name\":\"brains\",\"command\":\"$PC/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"/wrong\"}}]}" ;;
    muse_redacted_wrong)
      mkdir -p "$HC/.config/muse"
      echo "{\"mcpServers\":{\"brains\":{\"env\":{\"BRAIND_HOME\":\"/wrong\"}}}}" >"$HC/.config/muse/settings.json"
      MJSON="{\"servers\":[{\"name\":\"brains\",\"command\":\"$PC/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}}]}" ;;
    claude_null_servers)
      echo '{"mcpServers":null}' >"$HC/.claude.json" ;;
    agy_null_row)
      echo '{"mcpServers":{"brains":null}}' >"$HC/.gemini/config/mcp_config.json" ;;
  esac
  rc="$(MUSE_LIST_JSON="$MJSON" PATH="$SC:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HC" \
    "$INSTALL" --home "$BHC" --prefix "$PC" --port 28999 >"$HC.out" 2>&1; echo $?)"
  check_ne "conflict ($kind): refused" "$rc" 0
  [ ! -e "$HC/.agents/AGENTS.md" ] && ok "conflict ($kind): AGENTS untouched" || bad "conflict ($kind): AGENTS untouched"
  lacks "conflict ($kind): cargo untouched" "cargo " "$LC"
done

# 4. --client-only rejects existing `connect` entry and --replace migrates it to `shim --harness`.
HCO="$SCRATCH/hco"; SCO="$SCRATCH/sco"; LCO="$SCRATCH/lco.log"
make_home_with_harnesses "$HCO" 1; make_stubs "$SCO" "$LCO"
BHCO="$HCO/.braind"; PCO="$HCO/prefix"
echo "{\"mcpServers\":{\"brains\":{\"command\":\"$PCO/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"$BHCO\"}}}}" >"$HCO/.claude.json"
rc="$(PATH="$SCO:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCO" \
  "$INSTALL" --client-only --remote http://127.0.0.1:27247 --home "$BHCO" --prefix "$PCO" >"$HCO.out" 2>&1; echo $?)"
check_ne "client-only rejects connect: exit nonzero" "$rc" 0
[ ! -e "$HCO/.agents/AGENTS.md" ] && ok "client-only rejects connect: AGENTS untouched" || bad "client-only rejects connect: AGENTS untouched"
rc="$(PATH="$SCO:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCO" \
  "$INSTALL" --client-only --remote http://127.0.0.1:27247 --home "$BHCO" --prefix "$PCO" --replace >"$HCO.rep.out" 2>&1; echo $?)"
check "client-only --replace migrates connect: exit 0" "$rc" 0
has "client-only --replace: removed old" "claude mcp remove -s user brains" "$LCO"
has "client-only --replace: added shim" "claude mcp add -s user brains -e BRAIND_HOME=$BHCO -- $PCO/bin/braind shim --harness claude" "$LCO"

# 5. Missing lean-beam-mcp still preflights conflicting lean4 when Lean setup is planned.
HL="$SCRATCH/hl"; SL="$SCRATCH/sl"; LL="$SCRATCH/ll.log"
make_home_with_harnesses "$HL" 0; make_stubs "$SL" "$LL"
BHL="$HL/.braind"; PL="$HL/prefix"
echo '{"mcpServers":{"lean4":{"command":"/wrong/beam","args":[],"env":{}}}}' >"$HL/.claude.json"
rc="$(FAKE_SYSTEMD_HOME="$HL" PATH="$SL:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HL" \
  "$INSTALL" --home "$BHL" --prefix "$PL" --port 28999 --no-start --no-seed --no-mcp --no-skills --dry-run >"$HL.opt.out" 2>&1; echo $?)"
check "lean4 dry-run --no-mcp --no-skills: exit 0" "$rc" 0
has "lean4 dry-run propagates --no-mcp --no-skills" "would run: clients/lean4 --install --no-mcp --no-skills" "$HL.opt.out"
lacks "lean4 dry-run --no-mcp: no mcp add planned" "would run: claude mcp add" "$HL.opt.out"
rc="$(FAKE_SYSTEMD_HOME="$HL" PATH="$SL:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HL" \
  "$INSTALL" --home "$BHL" --prefix "$PL" --port 28999 --no-start --no-seed --no-mcp --dry-run >"$HL.nomcp.out" 2>&1; echo $?)"
check "lean4 dry-run --no-mcp (skills on): exit 0" "$rc" 0
has "lean4 dry-run --no-mcp keeps skills" "would run: clients/lean4 --install --no-mcp" "$HL.nomcp.out"
lacks "lean4 dry-run --no-mcp omits --no-skills" "clients/lean4 --install --no-mcp --no-skills" "$HL.nomcp.out"
lacks "lean4 dry-run --no-mcp: no mcp add planned (skills on)" "would run: claude mcp add" "$HL.nomcp.out"
rc="$(FAKE_SYSTEMD_HOME="$HL" PATH="$SL:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HL" \
  "$INSTALL" --home "$BHL" --prefix "$PL" --port 28999 --no-start --no-seed --no-skills >"$HL.conf.out" 2>&1; echo $?)"
check_ne "missing beam + lean4 conflict: refused before publish" "$rc" 0
[ ! -e "$HL/.agents/AGENTS.md" ] && ok "missing beam + lean4 conflict: AGENTS untouched" || bad "missing beam + lean4 conflict: AGENTS untouched"
lacks "missing beam + lean4 conflict: cargo untouched" "cargo " "$LL"

# 6. Edited unmanaged braind-agent.md, agy skill, and muse skill preserved unless --replace (with backup).
HA="$SCRATCH/ha"; SA="$SCRATCH/sa"; LA="$SCRATCH/la.log"
make_home_with_harnesses "$HA" 1; make_stubs "$SA" "$LA"
mkdir -p "$HA/.claude/agents" "$HA/.gemini/config/skills/decide" "$HA/.config/muse/skills/decide"
echo "custom local agent" >"$HA/.claude/agents/braind-agent.md"
echo "custom agy skill" >"$HA/.gemini/config/skills/decide/SKILL.md"
echo "custom muse skill" >"$HA/.config/muse/skills/decide/SKILL.md"
BHA="$HA/.braind"; PA="$HA/prefix"
rc="$(FAKE_SYSTEMD_HOME="$HA" FAKE_DAEMON_UP=0 PATH="$SA:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HA" \
  "$INSTALL" --home "$BHA" --prefix "$PA" --port 28999 --no-start --no-seed --no-lean4 >"$HA.out" 2>&1; echo $?)"
check_ne "edited client files: refused without --replace" "$rc" 0
check "edited braind-agent.md: contents preserved" "$(cat "$HA/.claude/agents/braind-agent.md")" "custom local agent"
check "edited agy skill: contents preserved" "$(cat "$HA/.gemini/config/skills/decide/SKILL.md")" "custom agy skill"
check "edited muse skill: contents preserved" "$(cat "$HA/.config/muse/skills/decide/SKILL.md")" "custom muse skill"
[ ! -e "$HA/.agents/AGENTS.md" ] && ok "edited client files: AGENTS untouched" || bad "edited client files: AGENTS untouched"

# 7. --replace backs up edited braind-agent.md, agy skill, and muse skill before replacing.
rc="$(FAKE_SYSTEMD_HOME="$HA" FAKE_DAEMON_UP=0 PATH="$SA:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HA" \
  "$INSTALL" --home "$BHA" --prefix "$PA" --port 28999 --no-start --no-seed --no-lean4 --replace >"$HA.rep.out" 2>&1; echo $?)"
check "edited client files --replace: exit 0" "$rc" 0
check "edited braind-agent.md --replace: backup saved" "$(cat "$HA/.claude/agents/braind-agent.md.bak-braind")" "custom local agent"
check "edited agy skill --replace: backup saved" "$(cat "$HA/.gemini/config/skills/decide/SKILL.md.bak-braind")" "custom agy skill"
check "edited muse skill --replace: backup saved" "$(cat "$HA/.config/muse/skills/decide/SKILL.md.bak-braind")" "custom muse skill"
cmp -s "$HA/.claude/agents/braind-agent.md" "$REPO/clients/claude-code/agents/braind-agent.md" \
  && ok "edited braind-agent.md --replace: source installed" || bad "edited braind-agent.md --replace: source installed"

# 7b. Codex recorded install runs ops-init before install codex (and --force on --replace),
#     skips cleanly when daemon is down on auto, and refuses before AGENTS/cargo on --no-start --skills.
HCX="$SCRATCH/hcx"; SCX="$SCRATCH/scx"; LCX="$SCRATCH/lcx.log"; BCX="$SCRATCH/bcx.log"
make_home_with_harnesses "$HCX" 1; make_stubs "$SCX" "$LCX"
BHCX="$HCX/.braind"; PCX="$HCX/prefix"
rc="$(FAKE_SYSTEMD_HOME="$HCX" FAKE_DAEMON_UP=0 BRAIN_BIN_LOG="$BCX" PATH="$SCX:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCX" \
  "$INSTALL" --home "$BHCX" --prefix "$PCX" --port 28999 --no-start --no-seed --no-lean4 --skills >"$HCX.refuse.out" 2>&1; echo $?)"
check_ne "codex --no-start --skills daemon down: refused" "$rc" 0
[ ! -e "$HCX/.agents/AGENTS.md" ] && ok "codex --no-start --skills daemon down: AGENTS untouched" || bad "codex --no-start --skills daemon down: AGENTS untouched"
lacks "codex --no-start --skills daemon down: cargo untouched" "cargo " "$LCX"
rc="$(FAKE_SYSTEMD_HOME="$HCX" FAKE_DAEMON_UP=0 BRAIN_BIN_LOG="$BCX" PATH="$SCX:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCX" \
  "$INSTALL" --home "$BHCX" --prefix "$PCX" --port 28999 --no-start --no-seed --no-lean4 >"$HCX.skip.out" 2>&1; echo $?)"
check "codex --no-start auto daemon down: exit 0" "$rc" 0
has "codex --no-start auto daemon down: prints skip hint" "skipping recorded codex install" "$HCX.skip.out"
lacks "codex --no-start auto daemon down: no install codex call" "install codex" "$BCX"
rc="$(FAKE_SYSTEMD_HOME="$HCX" FAKE_DAEMON_UP=1 BRAIN_BIN_LOG="$BCX" PATH="$SCX:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCX" \
  "$INSTALL" --home "$BHCX" --prefix "$PCX" --port 28999 --no-start --no-seed --no-lean4 --replace >"$HCX.up.out" 2>&1; echo $?)"
check "codex daemon up --replace: exit 0" "$rc" 0
has "codex daemon up: ops-init called" "braind install ops-init" "$BCX"
has "codex daemon up: install codex --force called" "braind install codex --force" "$BCX"
ops_line="$(grep -n 'braind install ops-init' "$BCX" | head -n1 | cut -d: -f1)"
codex_line="$(grep -n 'braind install codex' "$BCX" | head -n1 | cut -d: -f1)"
[ -n "$ops_line" ] && [ -n "$codex_line" ] && [ "$ops_line" -lt "$codex_line" ] \
  && ok "codex daemon up: ops-init precedes install codex" || bad "codex daemon up: ops-init precedes install codex"

# 8. --dry-run writes nothing and previews all 4 harnesses.
HD="$SCRATCH/hd"; SD="$SCRATCH/sd"; LD="$SCRATCH/ld.log"
make_home_with_harnesses "$HD" 1; make_stubs "$SD" "$LD"
BHD="$HD/.braind"; PD="$HD/prefix"
rc="$(PATH="$SD:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HD" \
  "$INSTALL" --home "$BHD" --prefix "$PD" --port 28999 --dry-run >"$HD.out" 2>&1; echo $?)"
check "--dry-run 4-harness: exit 0" "$rc" 0
has "--dry-run: claude brains" "would run: claude mcp add -s user brains" "$HD.out"
has "--dry-run: codex lean4" "would run: codex mcp add lean4" "$HD.out"
has "--dry-run: agy brains" "would run: agy mcp add --env BRAIND_HOME=$BHD brains" "$HD.out"
has "--dry-run: muse lean4" "would run: muse mcp add lean4 --user" "$HD.out"
[ ! -e "$HD/.agents/AGENTS.md" ] && ok "--dry-run: AGENTS not written" || bad "--dry-run: AGENTS not written"
[ ! -e "$LD" ] && ok "--dry-run: no stub invoked" || bad "--dry-run: no stub invoked"

echo "pass=$PASS fail=$FAIL"
[ "$FAIL" = 0 ]
