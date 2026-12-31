#!/usr/bin/env bash
# Committed scratch-HOME regression suite for multi-harness MCP registration,
# Lean 4 opt-out propagation, client-file conflict preservation, and
# --client-only transport checks in install.sh. Never touches real HOME.
set -uo pipefail
unset BRAIND_HOME AGY_CONFIG_DIR AGY_SKILLS_DIR CODEX_HOME XDG_CONFIG_HOME BRAIND_GRPC_URL PI_CODING_AGENT_DIR CARGO_TARGET_DIR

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
for b in braind-decide braind-prove-rs braind-artifacts; do
  printf '#!/bin/sh\nexit 0\n' >"$SCRATCH/target/release/$b"
  chmod +x "$SCRATCH/target/release/$b"
done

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
  for h in claude codex agy pi; do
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
  mkdir -p "$h/.claude/skills" "$h/.codex/skills" "$h/.gemini/config/skills" "$h/.pi/agent" "$h/prefix/bin"
  if [ "$with_beam" = 1 ]; then
    mkdir -p "$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin"
    printf '#!/bin/sh\nexit 0\n' >"$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
    chmod +x "$h/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
  fi
}

# 1. Fresh 4-harness install registers brains + lean4 across all 5 CLIs.
H1="$SCRATCH/h1"; S1="$SCRATCH/s1"; L1="$SCRATCH/l1.log"
make_home_with_harnesses "$H1" 1; make_stubs "$S1" "$L1"
BH1="$H1/.braind"; P1="$H1/prefix"
BEAM1="$H1/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
rc="$(PATH="$S1:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$H1" \
  "$INSTALL" --home "$BH1" --prefix "$P1" --port 28999 >"$H1.out" 2>&1; echo $?)"
check "fresh 5-harness: exit 0" "$rc" 0
has "fresh 5-harness: claude brains" "claude mcp add -s user brains -e BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness claude" "$L1"
has "fresh 5-harness: claude braind-decide" "claude mcp add -s user braind-decide -e BRAIND_HOME=$BH1 -- $P1/bin/braind-decide" "$L1"
has "fresh 5-harness: claude braind-prove-rs" "claude mcp add -s user braind-prove-rs -e BRAIND_HOME=$BH1 -- $P1/bin/braind-prove-rs" "$L1"
has "fresh 5-harness: claude braind-artifacts" "claude mcp add -s user braind-artifacts -e BRAIND_HOME=$BH1 -- $P1/bin/braind-artifacts" "$L1"
has "fresh 5-harness: claude lean4" "claude mcp add -s user lean4 -- $BEAM1" "$L1"
has "fresh 5-harness: codex brains" "codex mcp add brains --env BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness codex" "$L1"
has "fresh 5-harness: codex braind-decide" "codex mcp add braind-decide --env BRAIND_HOME=$BH1 -- $P1/bin/braind-decide" "$L1"
has "fresh 5-harness: codex braind-prove-rs" "codex mcp add braind-prove-rs --env BRAIND_HOME=$BH1 -- $P1/bin/braind-prove-rs" "$L1"
has "fresh 5-harness: codex braind-artifacts" "codex mcp add braind-artifacts --env BRAIND_HOME=$BH1 -- $P1/bin/braind-artifacts" "$L1"
has "fresh 5-harness: codex lean4" "codex mcp add lean4 -- $BEAM1" "$L1"
has "fresh 5-harness: agy brains" "agy mcp add --env BRAIND_HOME=$BH1 brains -- $P1/bin/braind shim --harness agy" "$L1"
has "fresh 5-harness: agy braind-decide" "agy mcp add --env BRAIND_HOME=$BH1 braind-decide -- $P1/bin/braind-decide" "$L1"
has "fresh 5-harness: agy braind-prove-rs" "agy mcp add --env BRAIND_HOME=$BH1 braind-prove-rs -- $P1/bin/braind-prove-rs" "$L1"
has "fresh 5-harness: agy braind-artifacts" "agy mcp add --env BRAIND_HOME=$BH1 braind-artifacts -- $P1/bin/braind-artifacts" "$L1"
has "fresh 5-harness: agy lean4" "agy mcp add lean4 -- $BEAM1" "$L1"
has "fresh 5-harness: muse brains" "muse mcp add brains --user -e BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness muse" "$L1"
has "fresh 5-harness: muse braind-decide" "muse mcp add braind-decide --user -e BRAIND_HOME=$BH1 -- $P1/bin/braind-decide" "$L1"
has "fresh 5-harness: muse braind-prove-rs" "muse mcp add braind-prove-rs --user -e BRAIND_HOME=$BH1 -- $P1/bin/braind-prove-rs" "$L1"
has "fresh 5-harness: muse braind-artifacts" "muse mcp add braind-artifacts --user -e BRAIND_HOME=$BH1 -- $P1/bin/braind-artifacts" "$L1"
has "fresh 5-harness: muse lean4" "muse mcp add lean4 --user -- $BEAM1" "$L1"
has "fresh 5-harness: pi brains" "pi mcp add brains --env BRAIND_HOME=$BH1 -- $P1/bin/braind shim --harness pi" "$L1"
has "fresh 5-harness: pi braind-decide" "pi mcp add braind-decide --env BRAIND_HOME=$BH1 -- $P1/bin/braind-decide" "$L1"
has "fresh 5-harness: pi braind-prove-rs" "pi mcp add braind-prove-rs --env BRAIND_HOME=$BH1 -- $P1/bin/braind-prove-rs" "$L1"
has "fresh 5-harness: pi braind-artifacts" "pi mcp add braind-artifacts --env BRAIND_HOME=$BH1 -- $P1/bin/braind-artifacts" "$L1"
has "fresh 5-harness: pi lean4" "pi mcp add lean4 -- $BEAM1" "$L1"
has "fresh 5-harness: prove-rs.toml created" "trusted_repo_roots = []" "$BH1/prove-rs.toml"
check "fresh 5-harness: prove-rs.toml mode 600" "$(stat -c '%a' "$BH1/prove-rs.toml")" 600
has "fresh 5-harness: muse serena" "muse mcp add serena --user -- uvx --from git+https://github.com/oraios/serena serena start-mcp-server" "$L1"

has "artifacts built by default" "-p braind-artifacts-mcp" "$L1"
has "artifacts isolated on loopback" "http://127.0.0.1:18781" "$BH1/artifacts.json"
has "artifacts user unit" "$P1/bin/braind-artifacts" "$H1/.config/systemd/user/braind-artifacts.service"
lacks "default does not install a shared proxy" "cargo install --locked" "$L1"
HA="$SCRATCH/artifacts"; SA="$SCRATCH/sa"; LA="$SCRATCH/artifacts.log"
make_home_with_harnesses "$HA" 0; make_stubs "$SA" "$LA"
run_artifact_fixture() {
  PATH="$SA:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HA" \
    "$INSTALL" --home "$HA/.braind" --prefix "$HA/prefix" --port 28999 "$@" >"$HA.log" 2>&1
}
run_artifact_fixture --no-artifacts
check "artifacts opt out" "$?" 0
lacks "opt out skips build and MCP" "braind-artifacts" "$LA"
run_artifact_fixture --artifacts-host 'https://wrong.example'
check_ne "artifacts rejects host with scheme" "$?" 0
run_artifact_fixture --artifacts-host previews.example.org --ferron --no-mcp
check "artifact host config" "$?" 0
has "host specific origin" "https://previews.example.org" "$HA/.braind/artifacts.json"
has "site uses supplied domain" "previews.example.org {" "$HA/.braind/artifacts.kdl"
lacks "proxy remains host managed" "CF_API_TOKEN" "$HA/.braind/artifacts.kdl"
run_artifact_fixture --artifacts-host wrong.example.org
check_ne "host mismatch rejected" "$?" 0
has "existing hostname preserved" "https://previews.example.org" "$HA/.braind/artifacts.json"
run_artifact_fixture --no-mcp
check "reinstall with saved hostname" "$?" 0
has "saved hostname survives reinstall" "https://previews.example.org" "$HA/.braind/artifacts.json"

# 1b. Claude Code ends up with one braind knowledge server: the installer's
#     user-scope stdio shim. The plugin declares none of its own.
check "one brains server: claude registrations from the installer" \
  "$(grep -c '^claude mcp add -s user brains ' "$L1")" 1
plugin_servers="$(python3 - "$REPO" <<'EOF'
import json, pathlib, sys
repo = pathlib.Path(sys.argv[1])
plugin = repo / "clients" / "claude-code"
declared = []
if (plugin / ".mcp.json").exists():
    declared += json.loads((plugin / ".mcp.json").read_text()).get("mcpServers", {})
manifest = json.loads((plugin / ".claude-plugin" / "plugin.json").read_text())
market = json.loads((repo / ".claude-plugin" / "marketplace.json").read_text())
for doc in [manifest, *market["plugins"]]:
    if "mcpServers" in doc:
        declared.append("mcpServers")
print(" ".join(declared) or "none")
EOF
)"
check "one brains server: the plugin declares no MCP server" "$plugin_servers" none

# 2. Idempotent rerun including Muse [REDACTED] verified against settings.json.
H2="$SCRATCH/h2"; S2="$SCRATCH/s2"; L2="$SCRATCH/l2.log"
make_home_with_harnesses "$H2" 1; make_stubs "$S2" "$L2"
mkdir -p "$H2/.config/muse"
BH2="$H2/.braind"; P2="$H2/prefix"; BEAM2="$H2/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
cat >"$H2/.claude.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","claude"],"env":{"BRAIND_HOME":"$BH2"}},"braind-decide":{"command":"$P2/bin/braind-decide","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-prove-rs":{"command":"$P2/bin/braind-prove-rs","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-artifacts":{"command":"$P2/bin/braind-artifacts","args":[],"env":{"BRAIND_HOME":"$BH2"}},"lean4":{"command":"$BEAM2","args":[],"env":{}}}}
EOF
cat >"$H2/.codex/config.toml" <<EOF
[mcp_servers.brains]
command = "$P2/bin/braind"
args = ["shim", "--harness", "codex"]
[mcp_servers.brains.env]
BRAIND_HOME = "$BH2"

[mcp_servers.braind-decide]
command = "$P2/bin/braind-decide"
[mcp_servers.braind-decide.env]
BRAIND_HOME = "$BH2"

[mcp_servers.braind-prove-rs]
command = "$P2/bin/braind-prove-rs"
[mcp_servers.braind-prove-rs.env]
BRAIND_HOME = "$BH2"
[mcp_servers.braind-artifacts]
command = "$P2/bin/braind-artifacts"
[mcp_servers.braind-artifacts.env]
BRAIND_HOME = "$BH2"

[mcp_servers.lean4]
command = "$BEAM2"
EOF
cat >"$H2/.gemini/config/mcp_config.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","agy"],"disabled":false,"env":{"BRAIND_HOME":"$BH2"}},"braind-decide":{"command":"$P2/bin/braind-decide","args":[],"disabled":false,"env":{"BRAIND_HOME":"$BH2"}},"braind-prove-rs":{"command":"$P2/bin/braind-prove-rs","args":[],"disabled":false,"env":{"BRAIND_HOME":"$BH2"}},"braind-artifacts":{"command":"$P2/bin/braind-artifacts","args":[],"disabled":false,"env":{"BRAIND_HOME":"$BH2"}},"lean4":{"command":"$BEAM2","disabled":false}}}
EOF
cat >"$H2/.config/muse/settings.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","muse"],"env":{"BRAIND_HOME":"$BH2"}},"braind-decide":{"command":"$P2/bin/braind-decide","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-prove-rs":{"command":"$P2/bin/braind-prove-rs","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-artifacts":{"command":"$P2/bin/braind-artifacts","args":[],"env":{"BRAIND_HOME":"$BH2"}}}}
EOF
mkdir -p "$H2/.pi/agent"
cat >"$H2/.pi/agent/mcp.json" <<EOF
{"mcpServers":{"brains":{"command":"$P2/bin/braind","args":["shim","--harness","pi"],"env":{"BRAIND_HOME":"$BH2"}},"braind-decide":{"command":"$P2/bin/braind-decide","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-prove-rs":{"command":"$P2/bin/braind-prove-rs","args":[],"env":{"BRAIND_HOME":"$BH2"}},"braind-artifacts":{"command":"$P2/bin/braind-artifacts","args":[],"env":{"BRAIND_HOME":"$BH2"}},"lean4":{"command":"$BEAM2","args":[],"env":{}}}}
EOF
MUSE_OK="{\"servers\":[{\"name\":\"brains\",\"command\":\"$P2/bin/braind\",\"args\":[\"shim\",\"--harness\",\"muse\"],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}},{\"name\":\"braind-decide\",\"command\":\"$P2/bin/braind-decide\",\"args\":[],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}},{\"name\":\"braind-prove-rs\",\"command\":\"$P2/bin/braind-prove-rs\",\"args\":[],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}},{\"name\":\"braind-artifacts\",\"command\":\"$P2/bin/braind-artifacts\",\"args\":[],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}},{\"name\":\"lean4\",\"command\":\"$BEAM2\",\"args\":[],\"env\":{}},{\"name\":\"serena\",\"command\":\"uvx\",\"args\":[\"--from\",\"git+https://github.com/oraios/serena\",\"serena\",\"start-mcp-server\"],\"env\":{}}]}"
rc="$(MUSE_LIST_JSON="$MUSE_OK" PATH="$S2:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$H2" \
  "$INSTALL" --home "$BH2" --prefix "$P2" --port 28999 >"$H2.out" 2>&1; echo $?)"
check "idempotent 5-harness (redacted muse): exit 0" "$rc" 0
lacks "idempotent 5-harness: no mcp add calls" "mcp add" "$L2"
has "idempotent 5-harness: muse brains already registered" "muse: brains already registered" "$H2.out"
has "idempotent 5-harness: pi brains already registered" "pi: brains already registered" "$H2.out"

# 3. Conflict preflights (including Muse wrong BRAIND_HOME, redacted wrong home, null JSON entries).
for kind in claude_bad codex_disabled agy_env muse_lean4_bad muse_wrong_home muse_redacted_wrong claude_null_servers agy_null_row pi_env; do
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
    pi_env)
      mkdir -p "$HC/.pi/agent"
      echo "{\"mcpServers\":{\"brains\":{\"command\":\"$PC/bin/braind\",\"args\":[\"shim\",\"--harness\",\"pi\"],\"env\":{\"BRAIND_HOME\":\"/wrong\"}}}}" >"$HC/.pi/agent/mcp.json" ;;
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

# 4b. A local install keeps an existing Muse `connect` entry for the same
#     daemon, and --replace migrates it to `shim --harness muse`.
HML="$SCRATCH/hml"; SML="$SCRATCH/sml"; LML="$SCRATCH/lml.log"
make_home_with_harnesses "$HML" 0; make_stubs "$SML" "$LML"
BHML="$HML/.braind"; PML="$HML/prefix"
MUSE_LEGACY="{\"servers\":[{\"name\":\"brains\",\"command\":\"$PML/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"$BHML\"}}]}"
rc="$(MUSE_LIST_JSON="$MUSE_LEGACY" PATH="$SML:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HML" \
  "$INSTALL" --home "$BHML" --prefix "$PML" --port 28999 >"$HML.out" 2>&1; echo $?)"
check "local muse connect entry: accepted" "$rc" 0
lacks "local muse connect entry: kept without --replace" "muse mcp remove brains" "$LML"
lacks "local muse connect entry: no second add" "muse mcp add brains " "$LML"
has "local muse connect entry: names the migration" "rerun with --replace to register shim --harness muse" "$HML.out"
rc="$(MUSE_LIST_JSON="$MUSE_LEGACY" PATH="$SML:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HML" \
  "$INSTALL" --home "$BHML" --prefix "$PML" --port 28999 --replace >"$HML.rep.out" 2>&1; echo $?)"
check "local muse connect --replace: exit 0" "$rc" 0
has "local muse connect --replace: removed old" "muse mcp remove brains --user" "$LML"
has "local muse connect --replace: added shim" "muse mcp add brains --user -e BRAIND_HOME=$BHML -- $PML/bin/braind shim --harness muse" "$LML"

# 4c. A side-by-side local install writes its own [grpc] port, preflights it,
#     and registers harnesses against that home, so its shim dials its daemon.
toml_port() { # <config.toml> <table> -> the table's port, or "unset"
  python3 -c 'import sys, tomllib
print(tomllib.load(open(sys.argv[1], "rb")).get(sys.argv[2], {}).get("port", "unset"))' "$1" "$2" 2>/dev/null
}
listening_ss() { # <stubdir> <port>: an ss that reports a listener on <port>
  cat >"$1/ss" <<EOF
#!/bin/sh
case "\$*" in *":$2") echo "LISTEN 0 128 127.0.0.1:$2" ;; esac
exit 0
EOF
}
HSS="$SCRATCH/hss"; SSS="$SCRATCH/sss"; LSS="$SCRATCH/lss.log"
make_home_with_harnesses "$HSS" 0; make_stubs "$SSS" "$LSS"
PSS="$HSS/prefix"
run_side() { # <fake-HOME> <stubdir> <output> [installer args...]
  local home="$1" stubs="$2" out="$3"; shift 3
  PATH="$stubs:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$home" \
    "$INSTALL" --prefix "$home/prefix" "$@" >"$out" 2>&1; echo $?
}
check "side-by-side: default daemon install" "$(run_side "$HSS" "$SSS" "$HSS.out")" 0
check "side-by-side: default [grpc] port" "$(toml_port "$HSS/.braind/config.toml" grpc)" 27247
check "side-by-side: documented example exit 0" \
  "$(run_side "$HSS" "$SSS" "$HSS.v1.out" --name braind-v1 --home "$HSS/.braind-v1" --port 27346)" 0
check "side-by-side: its HTTP port" "$(toml_port "$HSS/.braind-v1/config.toml" daemon)" 27346
check "side-by-side: its derived [grpc] port" "$(toml_port "$HSS/.braind-v1/config.toml" grpc)" 27347
has "side-by-side: claude dials its home" "claude mcp add -s user braind-v1 -e BRAIND_HOME=$HSS/.braind-v1 -- $PSS/bin/braind-v1 shim --harness claude" "$LSS"
has "side-by-side: muse dials its home" "muse mcp add braind-v1 --user -e BRAIND_HOME=$HSS/.braind-v1 -- $PSS/bin/braind-v1 shim --harness muse" "$LSS"
check "side-by-side --grpc-port: exit 0" \
  "$(run_side "$HSS" "$SSS" "$HSS.v2.out" --name braind-v2 --home "$HSS/.braind-v2" --port 27446 --grpc-port 30123)" 0
check "side-by-side --grpc-port: written" "$(toml_port "$HSS/.braind-v2/config.toml" grpc)" 30123
has "side-by-side: plan names both ports" ", port 27446, grpc port 30123, " "$HSS.v2.out"

# The gRPC port is preflighted before anything is written or built.
for pre in derived flag kept; do
  HP="$SCRATCH/hp_$pre"; SP="$SCRATCH/sp_$pre"; LP="$SCRATCH/lp_$pre.log"
  make_home_with_harnesses "$HP" 0; make_stubs "$SP" "$LP"; listening_ss "$SP" 29555
  case "$pre" in
    derived) args=(--port 29554) ;;
    flag) args=(--port 28999 --grpc-port 29555) ;;
    kept) mkdir -p "$HP/.braind"; printf '[daemon]\nport = 28999\n[grpc]\nport = 29555\n' >"$HP/.braind/config.toml"; args=() ;;
  esac
  check_ne "grpc port busy ($pre): refused" "$(run_side "$HP" "$SP" "$HP.out" "${args[@]}")" 0
  has "grpc port busy ($pre): names the port" "gRPC port 29555 is in use by another process" "$HP.out"
  [ ! -e "$HP/.agents/AGENTS.md" ] && ok "grpc port busy ($pre): AGENTS untouched" || bad "grpc port busy ($pre): AGENTS untouched"
  lacks "grpc port busy ($pre): cargo untouched" "cargo " "$LP"
done

# A disabled listener is not preflighted; contradictions are refused.
HGC="$SCRATCH/hgc"; SGC="$SCRATCH/sgc"; LGC="$SCRATCH/lgc.log"
make_home_with_harnesses "$HGC" 0; make_stubs "$SGC" "$LGC"; listening_ss "$SGC" 27247
mkdir -p "$HGC/.braind"
printf '[daemon]\nport = 28999\n[grpc]\nenabled = false\n' >"$HGC/.braind/config.toml"
check "grpc disabled: busy default port ignored" "$(run_side "$HGC" "$SGC" "$HGC.off.out")" 0
printf '[daemon]\nport = 28999\n' >"$HGC/.braind/config.toml"
check_ne "kept config without [grpc] port: busy 27247 refused" "$(run_side "$HGC" "$SGC" "$HGC.busy.out")" 0
has "kept config without [grpc] port: says how to set it" "[grpc] port" "$HGC.busy.out"
check_ne "kept config without [grpc] port: other --grpc-port refused" \
  "$(run_side "$HGC" "$SGC" "$HGC.flag.out" --grpc-port 30001)" 0
has "kept config without [grpc] port: names the listening port" "listens on gRPC port 27247, not 30001" "$HGC.flag.out"
printf '[daemon]\nport = 28999\n[grpc]\nport = 30002\n' >"$HGC/.braind/config.toml"
check_ne "kept [grpc] port: contradicting --grpc-port refused" \
  "$(run_side "$HGC" "$SGC" "$HGC.contra.out" --grpc-port 30001)" 0
check "kept [grpc] port: matching --grpc-port accepted" \
  "$(run_side "$HGC" "$SGC" "$HGC.match.out" --grpc-port 30002)" 0
rm -rf "$HGC/.braind"
check_ne "--grpc-port equal to --port refused" \
  "$(run_side "$HGC" "$SGC" "$HGC.same.out" --port 28999 --grpc-port 28999)" 0
check_ne "--grpc-port out of range refused" \
  "$(run_side "$HGC" "$SGC" "$HGC.range.out" --port 65535)" 0
[ ! -e "$HGC/.braind/config.toml" ] && ok "refused ports: no config written" || bad "refused ports: no config written"
check_ne "--client-only refuses --grpc-port" \
  "$(run_side "$HGC" "$SGC" "$HGC.co.out" --client-only --remote http://127.0.0.1:27247 --grpc-port 30001)" 0
has "--client-only refuses --grpc-port: says why" "--client-only does not use --grpc-port" "$HGC.co.out"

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
has "edited client files --replace: pi package installed" "pi install $REPO/clients/pi" "$LA"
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

# 8. --dry-run writes nothing and previews all 5 harnesses.
HD="$SCRATCH/hd"; SD="$SCRATCH/sd"; LD="$SCRATCH/ld.log"
make_home_with_harnesses "$HD" 1; make_stubs "$SD" "$LD"
BHD="$HD/.braind"; PD="$HD/prefix"
rc="$(PATH="$SD:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HD" \
  "$INSTALL" --home "$BHD" --prefix "$PD" --port 28999 --dry-run >"$HD.out" 2>&1; echo $?)"
check "--dry-run 5-harness: exit 0" "$rc" 0
has "--dry-run: claude brains" "would run: claude mcp add -s user brains" "$HD.out"
has "--dry-run: codex lean4" "would run: codex mcp add lean4" "$HD.out"
has "--dry-run: agy brains" "would run: agy mcp add --env BRAIND_HOME=$BHD brains" "$HD.out"
has "--dry-run: muse lean4" "would run: muse mcp add lean4 --user" "$HD.out"
has "--dry-run: pi brains" "would run: pi mcp add brains" "$HD.out"
[ ! -e "$HD/.agents/AGENTS.md" ] && ok "--dry-run: AGENTS not written" || bad "--dry-run: AGENTS not written"
[ ! -e "$LD" ] && ok "--dry-run: no stub invoked" || bad "--dry-run: no stub invoked"

# 9. Redirected AGY_SKILLS_DIR preserves edited skill and backs up on --replace.
HAG="$SCRATCH/hag"; SAG="$SCRATCH/sag"; LAG="$SCRATCH/lag.log"; ALT_AGY="$SCRATCH/alt-agy-skills"
make_home_with_harnesses "$HAG" 1; make_stubs "$SAG" "$LAG"
mkdir -p "$ALT_AGY/decide"
echo "custom alt agy" >"$ALT_AGY/decide/SKILL.md"
rc="$(FAKE_SYSTEMD_HOME="$HAG" FAKE_DAEMON_UP=0 AGY_SKILLS_DIR="$ALT_AGY" PATH="$SAG:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HAG" \
  "$INSTALL" --home "$HAG/.braind" --prefix "$HAG/prefix" --port 28999 --no-start --no-seed --no-lean4 >"$HAG.out" 2>&1; echo $?)"
check_ne "redirected AGY_SKILLS_DIR edit: refused without --replace" "$rc" 0
check "redirected AGY_SKILLS_DIR edit: preserved" "$(cat "$ALT_AGY/decide/SKILL.md")" "custom alt agy"
rc="$(FAKE_SYSTEMD_HOME="$HAG" FAKE_DAEMON_UP=0 AGY_SKILLS_DIR="$ALT_AGY" PATH="$SAG:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HAG" \
  "$INSTALL" --home "$HAG/.braind" --prefix "$HAG/prefix" --port 28999 --no-start --no-seed --no-lean4 --replace >"$HAG.rep.out" 2>&1; echo $?)"
check "redirected AGY_SKILLS_DIR --replace: exit 0" "$rc" 0
check "redirected AGY_SKILLS_DIR --replace: backup saved" "$(cat "$ALT_AGY/decide/SKILL.md.bak-braind")" "custom alt agy"

# 10. Redirected CODEX_HOME and XDG_CONFIG_HOME are used in MCP preflight.
HOV="$SCRATCH/hov"; SOV="$SCRATCH/sov"; LOV="$SCRATCH/lov.log"
ALT_CODEX="$SCRATCH/alt-codex"; ALT_XDG="$SCRATCH/alt-xdg"; ALT_PI="$SCRATCH/alt-pi"
make_home_with_harnesses "$HOV" 1; make_stubs "$SOV" "$LOV"
mkdir -p "$ALT_CODEX" "$ALT_XDG/muse"
echo '[mcp_servers.brains]' >"$ALT_CODEX/config.toml"
echo 'command = "/wrong/braind"' >>"$ALT_CODEX/config.toml"
rc="$(CODEX_HOME="$ALT_CODEX" PATH="$SOV:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HOV" \
  "$INSTALL" --home "$HOV/.braind" --prefix "$HOV/prefix" --port 28999 >"$HOV.codex.out" 2>&1; echo $?)"
check_ne "redirected CODEX_HOME conflict: refused" "$rc" 0
[ ! -e "$HOV/.agents/AGENTS.md" ] && ok "redirected CODEX_HOME conflict: AGENTS untouched" || bad "redirected CODEX_HOME conflict: AGENTS untouched"
echo '{"mcpServers":{"brains":{"env":{"BRAIND_HOME":"/wrong"}}}}' >"$ALT_XDG/muse/settings.json"
MUSE_RED="{\"servers\":[{\"name\":\"brains\",\"command\":\"$HOV/prefix/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}}]}"
rc="$(XDG_CONFIG_HOME="$ALT_XDG" MUSE_LIST_JSON="$MUSE_RED" PATH="$SOV:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HOV" \
  "$INSTALL" --home "$HOV/.braind" --prefix "$HOV/prefix" --port 28999 >"$HOV.xdg.out" 2>&1; echo $?)"
check_ne "redirected XDG_CONFIG_HOME muse mismatch: refused" "$rc" 0
[ ! -e "$HOV/.agents/AGENTS.md" ] && ok "redirected XDG_CONFIG_HOME muse mismatch: AGENTS untouched" || bad "redirected XDG_CONFIG_HOME muse mismatch: AGENTS untouched"
mkdir -p "$ALT_PI"
echo '{"mcpServers":{"brains":{"command":"/wrong/braind"}}}' >"$ALT_PI/mcp.json"
rc="$(PI_CODING_AGENT_DIR="$ALT_PI" PATH="$SOV:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HOV" \
  "$INSTALL" --home "$HOV/.braind" --prefix "$HOV/prefix" --port 28999 >"$HOV.pi.out" 2>&1; echo $?)"
check_ne "redirected PI_CODING_AGENT_DIR conflict: refused" "$rc" 0
[ ! -e "$HOV/.agents/AGENTS.md" ] && ok "redirected PI_CODING_AGENT_DIR conflict: AGENTS untouched" || bad "redirected PI_CODING_AGENT_DIR conflict: AGENTS untouched"

# 11. Shared Lean 4 skill payload edit refused before AGENTS/cargo without --replace.
HLP="$SCRATCH/hlp"; SLP="$SCRATCH/slp"; LLP="$SCRATCH/llp.log"
make_home_with_harnesses "$HLP" 0; make_stubs "$SLP" "$LLP"
mkdir -p "$HLP/.local/share/braind/lean4/skill"
echo "local lean4 edit" >"$HLP/.local/share/braind/lean4/skill/SKILL.md"
rc="$(FAKE_SYSTEMD_HOME="$HLP" FAKE_DAEMON_UP=0 PATH="$SLP:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HLP" \
  "$INSTALL" --home "$HLP/.braind" --prefix "$HLP/prefix" --port 28999 --no-start --no-seed >"$HLP.out" 2>&1; echo $?)"
check_ne "edited lean4 skill payload: refused without --replace" "$rc" 0
check "edited lean4 skill payload: preserved" "$(cat "$HLP/.local/share/braind/lean4/skill/SKILL.md")" "local lean4 edit"
[ ! -e "$HLP/.agents/AGENTS.md" ] && ok "edited lean4 skill payload: AGENTS untouched" || bad "edited lean4 skill payload: AGENTS untouched"

# 12. Real user session with NO pre-created harness dirs still registers all 5 CLIs.
HF="$SCRATCH/hf"; SF="$SCRATCH/sf"; LF="$SCRATCH/lf.log"
mkdir -p "$HF"; make_stubs "$SF" "$LF"
rc="$(FAKE_SYSTEMD_HOME="$HF" FAKE_DAEMON_UP=0 PATH="$SF:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HF" \
  "$INSTALL" --home "$HF/.braind" --prefix "$HF/prefix" --port 28999 --no-start --no-seed --no-skills --dry-run >"$HF.out" 2>&1; echo $?)"
check "fresh no-dirs real session: exit 0" "$rc" 0
has "fresh no-dirs: plans claude brains" "would run: claude mcp add -s user brains" "$HF.out"
has "fresh no-dirs: plans codex lean4" "would run: codex mcp add lean4" "$HF.out"
has "fresh no-dirs: plans agy brains" "would run: agy mcp add --env BRAIND_HOME=$HF/.braind brains" "$HF.out"
has "fresh no-dirs: plans muse brains" "would run: muse mcp add brains --user" "$HF.out"
has "fresh no-dirs: plans pi brains" "would run: pi mcp add brains" "$HF.out"

# 13. --client-only --remote validates existing config.toml [grpc] remote.
HCM="$SCRATCH/hcm"; SCM="$SCRATCH/scm"; LCM="$SCRATCH/lcm.log"
make_home_with_harnesses "$HCM" 1; make_stubs "$SCM" "$LCM"
mkdir -p "$HCM/.braind"
printf '[daemon]\nport = 27246\n' >"$HCM/.braind/config.toml"
rc="$(PATH="$SCM:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCM" \
  "$INSTALL" --client-only --remote http://10.0.0.5:27247 --home "$HCM/.braind" --prefix "$HCM/prefix" >"$HCM.local.out" 2>&1; echo $?)"
check_ne "client-only rejects existing local config: exit nonzero" "$rc" 0
[ ! -e "$HCM/.agents/AGENTS.md" ] && ok "client-only local config: AGENTS untouched" || bad "client-only local config: AGENTS untouched"
printf '[grpc]\nremote = "http://10.0.0.9:27247"\n' >"$HCM/.braind/config.toml"
rc="$(PATH="$SCM:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCM" \
  "$INSTALL" --client-only --remote http://10.0.0.5:27247 --home "$HCM/.braind" --prefix "$HCM/prefix" >"$HCM.diff.out" 2>&1; echo $?)"
check_ne "client-only rejects mismatched remote config: exit nonzero" "$rc" 0
printf '[grpc]\nremote = "http://10.0.0.5:27247"\n' >"$HCM/.braind/config.toml"
rc="$(PATH="$SCM:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HCM" \
  "$INSTALL" --client-only --remote http://10.0.0.5:27247 --home "$HCM/.braind" --prefix "$HCM/prefix" >"$HCM.ok.out" 2>&1; echo $?)"
check "client-only accepts matching remote config: exit 0" "$rc" 0

# 14. Default local seeding pins --transport http even when BRAIND_GRPC_URL is set.
HSD="$SCRATCH/hsd"; SSD="$SCRATCH/ssd"; LSD="$SCRATCH/lsd.log"; BSD="$SCRATCH/bsd.log"
make_home_with_harnesses "$HSD" 1; make_stubs "$SSD" "$LSD"
rc="$(FAKE_SYSTEMD_HOME="$HSD" FAKE_DAEMON_UP=1 BRAIND_GRPC_URL=http://10.0.0.9:27247 BRAIN_BIN_LOG="$BSD" PATH="$SSD:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HSD" \
  "$INSTALL" --home "$HSD/.braind" --prefix "$HSD/prefix" --port 28999 --no-start --no-lean4 --no-skills --seed >"$HSD.out" 2>&1; echo $?)"
check "seed pins http: exit 0" "$rc" 0
has "seed pins http: seeds/braind uses --transport http" "corpus import seeds/braind --transport http" "$BSD"
has "seed pins http: seeds/review uses --transport http" "corpus import seeds/review --transport http" "$BSD"
has "seed pins http: personas uses --transport http" "corpus import personas --transport http" "$BSD"

# 15. Stale BRAIND_GRPC_URL in existing MCP registration env is rejected (direct, redacted Muse, non-Muse).
for gkind in claude_grpc muse_grpc muse_redacted_grpc agy_lean4_null_args muse_lean4_null_args; do
  HG="$SCRATCH/hg_$gkind"; SG="$SCRATCH/sg_$gkind"; LG="$SCRATCH/lg_$gkind.log"
  make_home_with_harnesses "$HG" 1; make_stubs "$SG" "$LG"
  BHG="$HG/.braind"; PG="$HG/prefix"; BEAMG="$HG/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
  MJSON='{"servers":[]}'
  case "$gkind" in
    claude_grpc)
      echo "{\"mcpServers\":{\"brains\":{\"command\":\"$PG/bin/braind\",\"args\":[\"shim\",\"--harness\",\"claude\"],\"env\":{\"BRAIND_HOME\":\"$BHG\",\"BRAIND_GRPC_URL\":\"http://old.example:27247\"}}}}" >"$HG/.claude.json" ;;
    muse_grpc)
      MJSON="{\"servers\":[{\"name\":\"brains\",\"command\":\"$PG/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"$BHG\",\"BRAIND_GRPC_URL\":\"http://old.example:27247\"}}]}" ;;
    muse_redacted_grpc)
      mkdir -p "$HG/.config/muse"
      echo "{\"mcpServers\":{\"brains\":{\"env\":{\"BRAIND_HOME\":\"$BHG\",\"BRAIND_GRPC_URL\":\"http://old.example:27247\"}}}}" >"$HG/.config/muse/settings.json"
      MJSON="{\"servers\":[{\"name\":\"brains\",\"command\":\"$PG/bin/braind\",\"args\":[\"connect\"],\"env\":{\"BRAIND_HOME\":\"[REDACTED]\"}}]}" ;;
    agy_lean4_null_args)
      echo "{\"mcpServers\":{\"lean4\":{\"command\":\"$BEAMG\",\"args\":null}}}" >"$HG/.gemini/config/mcp_config.json" ;;
    muse_lean4_null_args)
      MJSON="{\"servers\":[{\"name\":\"lean4\",\"command\":\"$BEAMG\",\"args\":null,\"env\":{}}]}" ;;
  esac
  rc="$(MUSE_LIST_JSON="$MJSON" PATH="$SG:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HG" \
    "$INSTALL" --home "$BHG" --prefix "$PG" --port 28999 >"$HG.out" 2>&1; echo $?)"
  check_ne "stale/null ($gkind): refused" "$rc" 0
  [ ! -e "$HG/.agents/AGENTS.md" ] && ok "stale/null ($gkind): AGENTS untouched" || bad "stale/null ($gkind): AGENTS untouched"
done

# 16. Standalone-to-integrated Lean skill payload upgrade succeeds using .SKILL.md.braind-managed (no client-digests.json).
HLU="$SCRATCH/hlu"; SLU="$SCRATCH/slu"; LLU="$SCRATCH/llu.log"
make_home_with_harnesses "$HLU" 0; make_stubs "$SLU" "$LLU"
mkdir -p "$HLU/.local/share/braind/lean4/skill"
printf 'pristine-v1-lean4-skill\n' >"$HLU/.local/share/braind/lean4/skill/SKILL.md"
printf 'pristine-v1-lean4-skill\n' >"$HLU/.local/share/braind/lean4/skill/.SKILL.md.braind-managed"
rc="$(FAKE_SYSTEMD_HOME="$HLU" FAKE_DAEMON_UP=0 PATH="$SLU:$PATH" CARGO_TARGET_DIR="$SCRATCH/target" env -u BRAIND_HOME HOME="$HLU" \
  "$INSTALL" --home "$HLU/.braind" --prefix "$HLU/prefix" --port 28999 --no-start --no-seed >"$HLU.out" 2>&1; echo $?)"
# cargo stub fails in clients/lean4 because dummy target isn't real lean4, OR preflight passes and reaches AGENTS.md!
[ -e "$HLU/.agents/AGENTS.md" ] && ok "standalone lean4 payload upgrade: passes preflight" || bad "standalone lean4 payload upgrade: passes preflight"
lacks "standalone lean4 payload upgrade: not flagged unmanaged" "unmanaged or locally edited" "$HLU.out"

echo "pass=$PASS fail=$FAIL"
[ "$FAIL" = 0 ]
