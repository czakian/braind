#!/usr/bin/env bash
# braind installer — builds, installs, and starts the daemon on this host.
#
#   ./install.sh                 build + install + systemd unit + seed + register + hooks
#   ./install.sh --no-seed       skip seeding toolbox/personas from this repo
#   ./install.sh --no-register   skip `claude mcp add` registration
#   ./install.sh --no-hooks      skip Claude Code review-hook install + codex plugin check
#   ./install.sh --cpu           skip GPU auto-detect; build candle on CPU (real encoder, slower)
#   PREFIX=~/.local ./install.sh binaries land in $PREFIX/bin (default ~/.local)
#
# GPU hosts (nvcc + nvidia-smi present) build candle on CUDA with an embed
# config pointing at cuda:0; other hosts build candle on CPU (the same encoder,
# slower). There is exactly ONE geometry (§5.1) and no hash/degraded build —
# the daemon fails hard rather than serve without a real encoder, so every
# install path builds candle (CPU or CUDA); there is no no-encoder build.
# Idempotent: re-runs rebuild, reinstall, restart, and skip already-seeded
# records. State lives in ~/.braind (override with BRAIND_HOME).
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin"
BRAIND_HOME="${BRAIND_HOME:-$HOME/.braind}"
# Daemon port: honor config.daemon.port from an existing config (first `port =`
# key in config.toml); fall back to the daemon default 27246 when unset/malformed.
# Match what the daemon's TOML parser accepts and nothing looser: an integer
# (underscores only between digit groups, stripped after capture), followed
# only by whitespace and/or a # comment. `port = 27300 # comment` and
# `port = 27_246` resolve; a partial-numeric value like `27300oops` (which
# the daemon itself refuses) falls back rather than half-parsing.
PORT="$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\(_[0-9][0-9]*\)*\)[[:space:]]*\(#.*\)\{0,1\}$/\1/p' "$BRAIND_HOME/config.toml" 2>/dev/null | head -1 | tr -d '_')"
case "$PORT" in (''|*[!0-9]*) PORT=27246 ;; esac
SEED=1 REGISTER=1 HOOKS=1 GPU=auto CPU_EXPLICIT=0
for arg in "$@"; do
  case "$arg" in
    --no-seed) SEED=0 ;;
    --no-register) REGISTER=0 ;;
    --no-hooks) HOOKS=0 ;;
    --cpu) GPU=0; CPU_EXPLICIT=1 ;;
    *) echo "unknown flag: $arg" >&2; exit 2 ;;
  esac
done

say() { printf '\033[1m[braind install]\033[0m %s\n' "$*"; }

command -v cargo >/dev/null || {
  echo "cargo not found — install Rust first: https://rustup.rs" >&2; exit 1; }
command -v curl >/dev/null || {
  echo "curl not found — install curl; the installer needs it for the daemon health wait and seeding" >&2; exit 1; }
command -v python3 >/dev/null || {
  echo "python3 not found — install python3; the installer needs it to wire ~/.claude/settings.json (and the hooks parse JSON with it)" >&2; exit 1; }

FEATURES=()
if [ "$GPU" = auto ] && command -v nvcc >/dev/null && command -v nvidia-smi >/dev/null; then
  GPU=1
fi
if [ "$GPU" = 1 ]; then
  FEATURES=(--features candle,cuda)
  say "GPU detected — building candle encoders on CUDA (first build is long)"
else
  GPU=0
  FEATURES=(--features candle)
  say "no GPU — building candle encoders on CPU (real geometry, slower; there is no hash/degraded build, §5.1)"
fi

# Build/config device consistency — checked BEFORE build/install so an
# auto-detect miss aborts without clobbering the installed binaries. A candle
# build must match the device its config demands or the daemon gets no encoder
# and fails hard. Only an explicit --cpu rewrites the config; a GPU auto-detect
# MISS whose config wants CUDA fails loudly rather than stranding the host on CPU.
if [ "$GPU" != 1 ] && [ -f "$BRAIND_HOME/config.toml" ] \
   && grep -qiE '^[[:space:]]*(device|profile)[[:space:]]*=[[:space:]]*"?(cuda|gpu)' "$BRAIND_HOME/config.toml"; then
  if [ "$CPU_EXPLICIT" = 1 ]; then
    # Rewrite ONLY the exact CUDA forms the [embed] section uses (device = "cuda…",
    # profile = "gpu") — an unanchored device=/profile= match would clobber
    # same-named keys in other config sections.
    sed -i -E 's/^([[:space:]]*device[[:space:]]*=[[:space:]]*)"cuda[^"]*"/\1"cpu"/; s/^([[:space:]]*profile[[:space:]]*=[[:space:]]*)"gpu"/\1"cpu"/' "$BRAIND_HOME/config.toml"
    say "--cpu: rewrote embed device/profile → cpu in $BRAIND_HOME/config.toml (was CUDA)"
  else
    echo "install: $BRAIND_HOME/config.toml wants a CUDA device but no GPU toolchain was detected (nvcc/nvidia-smi missing from PATH). Fix PATH for a GPU install, or re-run with --cpu to switch this host to CPU." >&2
    exit 1
  fi
fi

cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" "${FEATURES[@]}"

mkdir -p "$BIN"
install -m755 "$REPO_ROOT/target/release/braind" "$REPO_ROOT/target/release/brainctl" "$BIN/"
say "installed braind + brainctl → $BIN"

# GPU hosts: point the embed backend at cuda:0 unless the user already
# has a config (never overwrite operator decisions).
if [ "$GPU" = 1 ] && [ ! -f "$BRAIND_HOME/config.toml" ]; then
  mkdir -p "$BRAIND_HOME"
  cat >"$BRAIND_HOME/config.toml" <<CFG
[defaults]
attach = ["toolbox", "personas"]

[embed]
backend = "candle"
profile = "gpu"
device = "cuda:0"
CFG
  say "wrote $BRAIND_HOME/config.toml (candle on cuda:0; models download on first start)"
fi

# --- maintenance scheduler (§12.2): enable background jobs on ALL hosts ---
# The daemon reads config once at startup, so this MUST land before the restart
# below. Decoupled from the GPU block above (which only writes on GPU hosts):
# ensure a base config exists, then append [maintenance] if it isn't already
# there. Never clobbers an operator's existing sections (grep-guarded).
CFG_FILE="$BRAIND_HOME/config.toml"
mkdir -p "$BRAIND_HOME"
if [ ! -f "$CFG_FILE" ]; then
  cat >"$CFG_FILE" <<'CFG'
[defaults]
attach = ["toolbox", "personas"]
CFG
  say "wrote base $CFG_FILE"
fi
if ! grep -q '\[maintenance' "$CFG_FILE"; then
  cat >>"$CFG_FILE" <<'CFG'

[maintenance]
# Runner is headless `claude`; §1c appends a scoped --mcp-config per run so
# writes land with actor.job set (not the host-token server registered below).
runner = ["claude", "-p", "{prompt}", "--permission-mode", "dontAsk", "--allowed-tools", "mcp__brains__*"]
# Brains no scheduled job ever touches — the overseer's evidence brain.
exclude = ["maintenance-audit"]

[maintenance.jobs.observe]
cadence = "hourly"
brains = "active-projects"

[maintenance.jobs.prune]
cadence = "daily"
brains = "*"

[maintenance.jobs.dedupe]
cadence = "daily"
brains = "*"

[maintenance.jobs.reground]
cadence = "weekly"
brains = "*"

[maintenance.jobs.synthesize]
cadence = "weekly"
brains = "*"

[maintenance.jobs.deepen]
cadence = "daily"
brains = "active-projects"

[maintenance.jobs.promote]
cadence = "weekly"
brains = "active-projects"

[maintenance.jobs.dream]
cadence = "nightly"
brains = "active-today"
CFG
  say "enabled [maintenance] scheduler in $CFG_FILE"
fi

# --- daemon: systemd user service when available, nohup fallback otherwise ---
start_fallback() {
  say "no systemd user session — starting with nohup (won't survive reboot)"
  pkill -x braind 2>/dev/null || true
  nohup "$BIN/braind" >"$BRAIND_HOME/braind.log" 2>&1 &
}

if command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1; then
  mkdir -p "$HOME/.config/systemd/user"
  cat >"$HOME/.config/systemd/user/braind.service" <<UNIT
[Unit]
Description=braind — per-host brain daemon (MCP server on 127.0.0.1:$PORT)
Documentation=https://github.com/czakian/braind
After=network.target

[Service]
Type=simple
ExecStart=$BIN/braind
Restart=on-failure
RestartSec=2
Environment=BRAIND_HOME=$BRAIND_HOME
Environment=RUST_LOG=info

[Install]
WantedBy=default.target
UNIT
  systemctl --user daemon-reload
  systemctl --user enable braind.service >/dev/null 2>&1 || true
  systemctl --user restart braind.service
  say "systemd user service enabled + started"
  # Keep the daemon alive after logout; harmless if it needs auth and fails.
  # $USER is unset in some non-login contexts (cron, containers) and this
  # script runs set -u, so fall back to id -un.
  LINGER_USER="${USER:-$(id -un)}"
  loginctl enable-linger "$LINGER_USER" 2>/dev/null \
    && say "linger enabled (daemon survives logout)" \
    || say "NOTE: could not enable linger — run 'loginctl enable-linger $LINGER_USER' (may need sudo)"
else
  mkdir -p "$BRAIND_HOME"
  start_fallback
fi

# The daemon binds /healthz only AFTER the encoder loads. On a first start with
# an empty cache that means downloading ~2.3GB of candle models (bge-m3 +
# colbert) then loading them — minutes, not seconds (and slower on CPU). Wait
# generously and say why, rather than the old 15s that false-fails a fresh install.
say "waiting for daemon (first start downloads ~2.3GB of candle models + loads them — can take a few minutes)"
up=0
for i in $(seq 1 600); do
  if curl -sf "http://127.0.0.1:$PORT/healthz" >/dev/null; then up=1; break; fi
  # Abort early on a genuine failure (bad config, bind clash, missing dep):
  # systemd gives up after its restart burst, so don't wait the full 10 min.
  if command -v systemctl >/dev/null 2>&1 \
     && [ "$(systemctl --user show braind.service -p ActiveState --value 2>/dev/null)" = failed ]; then
    echo "braind.service failed to start — check: systemctl --user status braind (or $BRAIND_HOME/braind.log)" >&2
    exit 1
  fi
  [ "$i" = 20 ] && say "still initializing (candle model download/load on first start)…"
  sleep 1
done
[ "$up" = 1 ] || {
  echo "daemon did not come up within ~10 min — check: systemctl --user status braind (or $BRAIND_HOME/braind.log)" >&2
  exit 1
}
TOKEN="$(cat "$BRAIND_HOME/token")"
say "daemon healthy on http://127.0.0.1:$PORT/mcp"

mcp_call() { # mcp_call <tool> <json-args> — bearer via 0600 --config file, not argv
  local cfg out; cfg="$(mktemp)"; chmod 600 "$cfg"
  printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" >"$cfg"
  out="$(curl -s --config "$cfg" -X POST "http://127.0.0.1:$PORT/mcp" \
    -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}")" || true
  rm -f "$cfg"
  printf '%s' "$out"
}

seed_call() { # seed_call <label> <tool> <json-args> — mcp_call with a LOUD failure note.
  # Fail-open: a seeding failure (auth mismatch, malformed corpus, daemon hiccup)
  # never aborts the install, but it must not vanish either — the operator gets a
  # NOTE on stderr. create_brain's "already exists" is the idempotent re-run path,
  # not a failure. Always returns 0 (set -e).
  local label="$1" out
  out="$(mcp_call "$2" "$3")"
  if printf '%s' "$out" | python3 -c '
import json, sys
try:
    d = json.loads(sys.stdin.read())
except Exception:
    sys.exit(1)  # empty/garbled body -> failure
if "error" in d:
    sys.exit(1)  # top-level JSON-RPC error -> failure
sys.exit(1 if d.get("result", {}).get("isError") else 0)
'; then
    printf '%s' "$out" | grep -o '"imported[^,]*' || true # import_corpus summary
  elif ! printf '%s' "$out" | grep -q 'already exists'; then
    echo "NOTE: seeding $label failed ($2): ${out:-no response from daemon}" >&2
  fi
  return 0
}

if [ "$SEED" = 1 ]; then
  say "seeding toolbox + personas regions from repo corpora"
  seed_call toolbox create_brain '{"name":"toolbox","scope":"global"}'
  seed_call personas create_brain '{"name":"personas","scope":"global"}'
  seed_call toolbox import_corpus "{\"brain\":\"toolbox\",\"sources\":[\"$REPO_ROOT/skills\"]}"
  seed_call personas import_corpus "{\"brain\":\"personas\",\"sources\":[\"$REPO_ROOT/personas\"]}"
  # maintenance-audit (§ overseer): the standalone evidence brain the scheduler
  # jobs and the overseer journal decisions into. Project-scope, on `exclude` so
  # no job ever maintains it; degrades gracefully if it already exists.
  seed_call maintenance-audit create_brain '{"name":"maintenance-audit","scope":"project"}'
  say "ensured maintenance-audit brain (project scope, excluded from jobs)"
fi

if [ "$REGISTER" = 1 ] && command -v claude >/dev/null; then
  claude mcp remove brains --scope user >/dev/null 2>&1 || true
  # Exposure window: `claude mcp add` has no header-file option, so the bearer
  # token rides this one argv and is readable in /proc/*/cmdline for the
  # (brief) duration of the call.
  claude mcp add --transport http --scope user brains "http://127.0.0.1:$PORT/mcp" \
    --header "Authorization: Bearer $TOKEN" >/dev/null
  say "registered as user-scope MCP server 'brains' in Claude Code"
else
  # Never print the literal token — anything on stdout lands in scrollback/logs.
  say "add to any MCP client (substitute your token: cat $BRAIND_HOME/token):"
  cat <<SNIP
  { "mcpServers": { "brains": {
      "type": "http",
      "url": "http://127.0.0.1:$PORT/mcp",
      "headers": { "Authorization": "Bearer \$(cat $BRAIND_HOME/token)" }
  } } }
SNIP
fi

# --- Claude Code command stubs (/think, /learn, /dev, /agentic, ...) ---
# Each stub fetches its live playbook from the toolbox brain and embeds a
# fallback copy, so a stale copy here only affects daemon-down behavior.
# Deliberately not gated by --no-hooks: stubs are client commands, not hooks.
mkdir -p "$HOME/.claude/commands"
install -m644 "$REPO_ROOT"/clients/claude-code/commands/*.md "$HOME/.claude/commands/"
say "installed Claude Code command stubs -> ~/.claude/commands/"

# --- Claude Code agent types (blackboard-bound sub-agents for /agentic) ---
# braind-agent carries the standing half of the dispatch contract in its
# system prompt, so orchestrators dispatch subagent_type: "braind-agent"
# and the prompt carries only run-specifics.
mkdir -p "$HOME/.claude/agents"
install -m644 "$REPO_ROOT"/clients/claude-code/agents/*.md "$HOME/.claude/agents/"
say "installed Claude Code agent types -> ~/.claude/agents/"

# --- knowledge (braind-knowledge submodule: checked-in domain brains) ---
# knowledge-sync moves knowledge daemon<->worktree; the post-merge git hook
# imports (reconcile) after every pull, on both the superproject and the
# knowledge repo. knowledge-curate runs the flywheel with claude as judge and
# opens a PR. Deliberately not enabled on a timer by default — enable with:
#   systemctl --user enable --now braind-knowledge-curate.timer
install -m755 "$REPO_ROOT/clients/git/knowledge-sync.sh" "$BIN/knowledge-sync"
install -m755 "$REPO_ROOT/clients/git/knowledge-curate.sh" "$BIN/knowledge-curate"
git -C "$REPO_ROOT" config core.hooksPath "$REPO_ROOT/clients/git/hooks" 2>/dev/null || true
if [ -d "$REPO_ROOT/braind-knowledge/brains" ]; then
  git -C "$REPO_ROOT/braind-knowledge" config core.hooksPath "$REPO_ROOT/clients/git/hooks" 2>/dev/null || true
  say "knowledge sync wired: knowledge-sync/knowledge-curate -> $BIN, post-merge reconcile on both repos"
else
  say "NOTE: braind-knowledge submodule not checked out — run: git submodule update --init"
fi
mkdir -p "$HOME/.config/systemd/user"
cat >"$HOME/.config/systemd/user/braind-knowledge-curate.service" <<UNIT
[Unit]
Description=braind knowledge curation (flywheel with Claude as judge)
[Service]
Type=oneshot
Environment=KNOWLEDGE_ROOT=$REPO_ROOT/braind-knowledge
ExecStart=$BIN/knowledge-curate synthesize
UNIT
cat >"$HOME/.config/systemd/user/braind-knowledge-curate.timer" <<UNIT
[Unit]
Description=weekly braind knowledge curation
[Timer]
OnCalendar=Sun 04:00
Persistent=true
RandomizedDelaySec=1h
[Install]
WantedBy=timers.target
UNIT

# --- overseer (§ hill-climbing improver for the improvers) ---
# Watches the maintenance jobs, A/B-tests candidate tooling on a CLONE of a real
# brain, and opens a human-merged PR only when a change empirically beats
# baseline. Runs against THIS braind repo (opens PRs here), so — like the curate
# timer — the units are written but NOT auto-enabled: enable on ONE maintainer
# host with `systemctl --user enable --now braind-overseer.timer`.
install -m755 "$REPO_ROOT/clients/git/brain-overseer.sh" "$BIN/brain-overseer" 2>/dev/null \
  && say "installed brain-overseer -> $BIN (enable: systemctl --user enable --now braind-overseer.timer)" \
  || say "NOTE: clients/git/brain-overseer.sh missing — overseer not installed"
cat >"$HOME/.config/systemd/user/braind-overseer.service" <<UNIT
[Unit]
Description=braind overseer (hill-climbing improver; A/B-gated, human-merged PRs)
[Service]
Type=oneshot
Environment=BRAIND_REPO=$REPO_ROOT
Environment=BRAIND_HOME=$BRAIND_HOME
ExecStart=$BIN/brain-overseer
UNIT
cat >"$HOME/.config/systemd/user/braind-overseer.timer" <<UNIT
[Unit]
Description=daily braind overseer cycle
[Timer]
OnCalendar=daily
Persistent=true
RandomizedDelaySec=1h
[Install]
WantedBy=timers.target
UNIT

# --- serena (symbol-grounding MCP — the dispatch contract's index) ---
# The /agentic corpus grounds symbols through serena (find_symbol,
# find_referencing_symbols); the root session activates the run's repo at
# survey time. Scope rule: one serena project PER REPO (activate_project
# auto-creates .serena/project.yml), mirroring .braind/brain.toml — never
# one home-directory-wide blob.
if command -v claude >/dev/null; then
  if ! claude plugin list 2>/dev/null | grep -q "serena@"; then
    say "installing serena plugin dependency (serena@claude-plugins-official)"
    claude plugin install serena@claude-plugins-official >/dev/null 2>&1 \
      && say "serena plugin installed — symbol grounding for /agentic runs" \
      || say "NOTE: could not install serena automatically — run: claude plugin install serena@claude-plugins-official"
  fi
  command -v uvx >/dev/null \
    || say "NOTE: uv/uvx not found — serena runs via uvx (install: https://docs.astral.sh/uv), then restart Claude Code"
fi

# --- Codex review hooks (the plan-execution flywheel's enforcement layer) ---
# The architect/junior_dev personas call /codex:adversarial-review and the
# orchestrator gate calls /codex:review; these hooks make the review posture
# automatic for interactive sessions: every `git commit` gets an async Codex
# review, and ExitPlanMode is gated by an adversarial plan review (fails
# open when Codex is unavailable). Requires the codex@openai-codex plugin.
if [ "$HOOKS" = 1 ] && ! command -v claude >/dev/null; then
  say "NOTE: claude CLI not found — skipped codex review hooks (rerun after installing Claude Code)"
elif [ "$HOOKS" = 1 ] && ! command -v jq >/dev/null; then
  say "NOTE: jq not found — skipped codex review hooks; the hook scripts parse their input with jq (install jq, then rerun)"
elif [ "$HOOKS" = 1 ]; then
  command -v timeout >/dev/null || command -v gtimeout >/dev/null \
    || say "NOTE: no timeout/gtimeout — plan reviews rely on the hook-level timeout alone (install coreutils for a graceful internal cap)"
  mkdir -p "$HOME/.claude/hooks"
  install -m755 "$REPO_ROOT/clients/claude-code/hooks/scripts/codex-review-on-commit.sh" \
                "$REPO_ROOT/clients/claude-code/hooks/scripts/codex-plan-adversarial-review.sh" \
                "$REPO_ROOT/clients/claude-code/hooks/scripts/braind-dispatch-guard.sh" \
                "$REPO_ROOT/clients/claude-code/hooks/scripts/braind-precompact-rearm.sh" \
                "$HOME/.claude/hooks/"
  python3 - <<'PY'
import json, os, sys
path = os.path.expanduser("~/.claude/settings.json")
cfg = {}
if os.path.exists(path):
    # A malformed settings.json must not traceback and strand the install
    # (set -e): say what to fix and exit cleanly.
    try:
        with open(path) as f:
            cfg = json.load(f)
    except Exception as e:
        sys.stderr.write(
            "install: could not parse %s (%s) — "
            "fix ~/.claude/settings.json (malformed JSON) and re-run\n" % (path, e))
        sys.exit(1)
hooks = cfg.setdefault("hooks", {})
home = os.path.expanduser("~")
commit = home + "/.claude/hooks/codex-review-on-commit.sh"
plan = home + "/.claude/hooks/codex-plan-adversarial-review.sh"
guard = home + "/.claude/hooks/braind-dispatch-guard.sh"
rearm = home + "/.claude/hooks/braind-precompact-rearm.sh"

def ensure(event, matcher, entry):
    groups = hooks.setdefault(event, [])
    for g in groups:
        for h in g.get("hooks", []):
            if entry["command"] == h.get("command"):
                return False  # already wired
    groups.append({"matcher": matcher, "hooks": [entry]})
    return True

changed = ensure("PostToolUse", "Bash", {
    "type": "command", "command": commit, "if": "Bash(git commit*)",
    "timeout": 900, "statusMessage": "Codex reviewing commit…",
    "async": True, "asyncRewake": True,
    "rewakeMessage": ("A Codex review of the commit just made has finished (output below). "
                      "Present the findings to the user. This is review-only — do not start "
                      "fixing anything unless the user asks."),
    "rewakeSummary": "Codex review of latest commit"})
changed |= ensure("PreToolUse", "ExitPlanMode", {
    "type": "command", "command": plan,
    "timeout": 900, "statusMessage": "Codex adversarial plan review…"})
changed |= ensure("PostToolUse", "ExitPlanMode", {
    "type": "command", "command": plan + " reset", "timeout": 10})
changed |= ensure("PreToolUse", "Agent|Task", {
    "type": "command", "command": guard, "timeout": 10})
# PreCompact: plain hook stdout becomes summarizer custom instructions —
# the only compaction channel that reaches the model's next context
# (PostCompact stdout is UI-only; SessionStart doesn't fire on compaction).
changed |= ensure("PreCompact", "manual|auto", {
    "type": "command", "command": rearm, "timeout": 10})
if changed:
    with open(path, "w") as f:
        json.dump(cfg, f, indent=2, ensure_ascii=False)
        f.write("\n")
print("hooks wired" if changed else "hooks already wired")
PY
  say "codex review hooks installed (commit review + adversarial plan gate)"
  # Dependency: the codex plugin supplies the companion script and the
  # /codex:review + /codex:adversarial-review commands the personas invoke.
  if ! claude plugin list 2>/dev/null | grep -q "codex@openai-codex"; then
    say "installing codex plugin dependency (codex@openai-codex)"
    claude plugin marketplace add openai/codex-plugin-cc >/dev/null 2>&1 || true
    claude plugin install codex@openai-codex >/dev/null 2>&1 \
      && say "codex plugin installed — run /codex:setup once in Claude Code to authenticate" \
      || say "NOTE: could not install codex plugin automatically — run: claude plugin marketplace add openai/codex-plugin-cc && claude plugin install codex@openai-codex"
  fi
fi

say "done. try: brainctl list  ·  curl -s localhost:$PORT/healthz  ·  systemctl --user status braind"
