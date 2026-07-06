#!/usr/bin/env bash
# brain-overseer — hill-climbing improver for braind's own maintenance tooling.
#
#   brain-overseer                 run one full cycle (default)
#   brain-overseer <subcommand> …  deterministic harness step (driven by the
#                                  claude protocol during a cycle)
#
# The overseer watches the maintenance jobs, proposes candidate improvements to
# the tooling (skills/hooks/jobs/thresholds/Rust), A/B-tests each on a CLONE of a
# real brain in an isolated scratch daemon, keeps only what empirically beats
# baseline, journals every outcome into `maintenance-audit`, and opens ONE
# human-merged PR for the winners. It never merges and never hot-patches the live
# daemon — the structural guarantee that makes a wide blast radius safe.
#
# Division of labor: this script does the DETERMINISTIC scaffolding (mint the
# scoped token, git worktree, clone brains, stand up an isolated scratch daemon,
# compute fitness metrics off that daemon, assert isolation). `claude -p` running
# the `overseer` protocol does the JUDGMENT (propose candidates, read prior
# experiments, decide winners) and writes experiment records to maintenance-audit.
set -euo pipefail

# ── environment ──────────────────────────────────────────────────────────────
BRAIND_HOME="${BRAIND_HOME:-$HOME/.braind}"
REPO="${BRAIND_REPO:-}"
if [[ -z "$REPO" ]]; then
  if [[ -f "$PWD/install.sh" && -d "$PWD/crates/braind" ]]; then REPO="$PWD"; fi
fi
LIVE_PORT="$(grep -oE '^port *= *[0-9]+' "$BRAIND_HOME/config.toml" 2>/dev/null | grep -oE '[0-9]+' || echo 27246)"
LIVE_ENDPOINT="http://127.0.0.1:$LIVE_PORT/mcp"
AUDIT_BRAIN="maintenance-audit"

log() { printf '[overseer] %s\n' "$*" >&2; }
die() { printf '[overseer] ERROR: %s\n' "$*" >&2; exit 1; }

host_token() { cat "$BRAIND_HOME/token" 2>/dev/null || die "no host token at $BRAIND_HOME/token"; }

# One JSON-RPC tools/call against an endpoint with a bearer. Args: endpoint token tool json-args
mcp() {
  local endpoint="$1" token="$2" tool="$3" args="$4" cfg out
  cfg="$(mktemp)"; chmod 600 "$cfg"
  printf 'header = "Authorization: Bearer %s"\n' "$token" >"$cfg"
  out="$(curl -s --config "$cfg" -X POST "$endpoint" -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$tool\",\"arguments\":$args}}")" || true
  rm -f "$cfg"
  printf '%s' "$out"
}

free_port() { python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'; }

# ── mint the scoped token (§1g) ──────────────────────────────────────────────
# Host token is used for exactly this one call; everything else uses the scoped
# token, which can write only maintenance-audit and read every brain.
mint_scoped() {
  local ttl="${1:-14400}" cfg out token
  cfg="$(mktemp)"; chmod 600 "$cfg"
  printf 'header = "Authorization: Bearer %s"\n' "$(host_token)" >"$cfg"
  out="$(curl -s --config "$cfg" -X POST "http://127.0.0.1:$LIVE_PORT/mint-job-token" \
    -H 'Content-Type: application/json' \
    -d "{\"job\":\"overseer\",\"brains\":[\"$AUDIT_BRAIN\"],\"ttl_secs\":$ttl}")" || true
  rm -f "$cfg"
  token="$(printf '%s' "$out" | python3 -c 'import sys,json; print(json.load(sys.stdin).get("token",""))' 2>/dev/null || true)"
  [[ -n "$token" ]] || die "mint-job-token failed: $out"
  printf '%s' "$token"
}

# ── clone a live brain into an isolated scratch home (reads only) ─────────────
# export is a READ of the committed snapshot (allowed while the daemon runs, the
# write-guard only blocks writes); import rebuilds it into the scratch store with
# no live token and no MRSW conflict.
clone_brain() {
  local live_brain="$1" scratch_home="$2" exportdir
  exportdir="$(mktemp -d)"
  BRAIND_HOME="$BRAIND_HOME" brainctl export "$live_brain" --out "$exportdir" >&2 \
    || die "export $live_brain failed"
  mkdir -p "$scratch_home/brains"
  BRAIND_HOME="$scratch_home" brainctl create "$live_brain" --scope project >/dev/null 2>&1 || true
  BRAIND_HOME="$scratch_home" brainctl import "$live_brain" "$exportdir" >&2 \
    || die "import $live_brain into scratch failed"
  rm -rf "$exportdir"
  log "cloned $live_brain → $scratch_home"
}

# ── stand up an isolated scratch daemon from the worktree binary ─────────────
# Pre-spawn assertion: scratch home AND port must differ from live, else refuse —
# an experiment must never touch ~/.braind. No [maintenance] jobs in the scratch
# config, so the scratch daemon never mutates the clone on its own.
scratch_up() {
  local scratch_home="$1" braind_bin="$2" port pidfile
  [[ "$scratch_home" != "$BRAIND_HOME" ]] || die "isolation: scratch home == live home"
  port="$(free_port)"
  [[ "$port" != "$LIVE_PORT" ]] || die "isolation: scratch port == live port"
  # The scratch daemon runs the SAME encoder as production — candle on cuda,
  # reading the live model cache read-only (models never mutate). There is no
  # hash/degraded fallback (§5.1): the braind binary fails hard without a live
  # encoder, so `$braind_bin` MUST be built with --features candle,cuda and this
  # host must have the GPU. A/B fitness measured under any other geometry would
  # be meaningless.
  cat >"$scratch_home/config.toml" <<CFG
[defaults]
attach = ["toolbox"]

[daemon]
bind = "127.0.0.1"
port = $port

[embed]
backend = "candle"
profile = "gpu"
device = "cuda:0"
model_cache = "$BRAIND_HOME/models"
CFG
  pidfile="$scratch_home/braind.pid"
  BRAIND_HOME="$scratch_home" "$braind_bin" >"$scratch_home/braind.log" 2>&1 &
  echo $! >"$pidfile"
  # Generous wait: candle model load adds several seconds on top of startup.
  for _ in $(seq 1 120); do
    curl -sf "http://127.0.0.1:$port/healthz" >/dev/null && break
    sleep 0.5
  done
  curl -sf "http://127.0.0.1:$port/healthz" >/dev/null \
    || die "scratch daemon did not come up (candle encoder required — see $scratch_home/braind.log)"
  log "scratch daemon up: port=$port home=$scratch_home"
  # Emit the handle the protocol consumes.
  printf 'SCRATCH_PORT=%s\nSCRATCH_TOKEN=%s\nSCRATCH_ENDPOINT=http://127.0.0.1:%s/mcp\n' \
    "$port" "$(cat "$scratch_home/token")" "$port"
}

scratch_down() {
  local scratch_home="$1"
  [[ -f "$scratch_home/braind.pid" ]] && kill "$(cat "$scratch_home/braind.pid")" 2>/dev/null || true
  rm -f "$scratch_home/braind.pid"
}

# ── fitness metrics off the scratch daemon (§5, reuse the MCP surface) ────────
# S/C from maintenance candidates + brain_status; never re-embed the export.
# Emits one JSON line: {dup_clusters, prunable, live, needs_evidence, stale, seq}.
metrics() {
  local endpoint="$1" token="$2" brain="$3"
  local dedupe prune status
  dedupe="$(mcp "$endpoint" "$token" maintenance "{\"brain\":\"$brain\",\"op\":\"candidates\",\"task\":\"dedupe\"}")"
  prune="$(mcp "$endpoint" "$token" maintenance "{\"brain\":\"$brain\",\"op\":\"candidates\",\"task\":\"prune\"}")"
  status="$(mcp "$endpoint" "$token" brain_status "{\"brain\":\"$brain\"}")"
  python3 - "$dedupe" "$prune" "$status" <<'PY'
import sys, json
def sc(s):
    try: return json.loads(s)["result"]["structuredContent"]
    except Exception: return {}
d, p, st = sc(sys.argv[1]), sc(sys.argv[2]), sc(sys.argv[3])
print(json.dumps({
    "dup_clusters": len(d.get("clusters", [])),
    "prunable": len(p.get("candidates", [])),
    "live": st.get("live"),
    "needs_evidence": st.get("needs_evidence"),
    "stale": st.get("stale"),
    "seq": (st.get("journal_head") or {}).get("seq"),
}))
PY
}

# Self-retrieval replay (§5 R): for a held-out sample of live records on the
# clone, a title/first-line query must still retrieve the source in top-k. Emits
# {sampled, hits, R}. Deleting/degrading records drops R → the ΔR≥0 veto.
replay() {
  local endpoint="$1" token="$2" brain="$3" k="${4:-5}" sample="${5:-20}"
  local status
  # Pull record titles via a broad think, then re-query each and check top-k.
  python3 - "$endpoint" "$token" "$brain" "$k" "$sample" <<'PY'
import sys, json, subprocess, tempfile, os
endpoint, token, brain, k, sample = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
def call(tool, args):
    cfg = tempfile.NamedTemporaryFile('w', delete=False); os.chmod(cfg.name, 0o600)
    cfg.write(f'header = "Authorization: Bearer {token}"\n'); cfg.close()
    body = json.dumps({"jsonrpc":"2.0","id":1,"method":"tools/call",
                       "params":{"name":tool,"arguments":args}})
    out = subprocess.run(["curl","-s","--config",cfg.name,"-X","POST",endpoint,
                          "-H","Content-Type: application/json","-d",body],
                         capture_output=True, text=True).stdout
    os.unlink(cfg.name)
    try: return json.loads(out)["result"]["structuredContent"]
    except Exception: return {}
# Held-out sample: broad query to enumerate some records with their refs+titles.
seed = call("think", {"query": "the", "brains": [brain], "n": sample})
items = seed.get("results", [])[:sample]
hits = 0; n = 0
for it in items:
    ref, title = it.get("record"), it.get("title")
    if not ref or not title: continue
    n += 1
    res = call("think", {"query": title, "brains": [brain], "n": k})
    got = [r.get("record") for r in res.get("results", [])[:k]]
    if ref in got: hits += 1
R = (hits / n) if n else 0.0
print(json.dumps({"sampled": n, "hits": hits, "R": round(R, 4)}))
PY
}

# Frozen-corpus retrieval-code floor (§1f). Emits the fixture nDCG@10.
evals_floor() {
  local worktree="$1"
  ( cd "$worktree" && cargo run -q -p brain-evals -- --fixtures 2>/dev/null ) \
    | awk '/AGGREGATE/{print $5}'
}

# ── full cycle ───────────────────────────────────────────────────────────────
cycle() {
  command -v claude >/dev/null || die "claude CLI required"
  command -v gh >/dev/null || die "gh CLI required"
  command -v brainctl >/dev/null || die "brainctl required"
  [[ -n "$REPO" && -d "$REPO/crates/braind" ]] || die "set BRAIND_REPO to the braind repo"
  curl -sf "http://127.0.0.1:$LIVE_PORT/healthz" >/dev/null || die "live daemon not healthy on $LIVE_PORT"

  # One-open-PR guard: never stack overseer PRs.
  if [[ -n "$(gh pr list --repo "$(gh_repo)" --author @me --label overseer --state open --json number -q '.[].number' 2>/dev/null)" ]]; then
    log "an overseer PR is already open — exiting (human merge is the gate)"; exit 0
  fi

  local token worktree scratch_root
  token="$(mint_scoped)"
  worktree="$(mktemp -d)/wt"
  scratch_root="$(mktemp -d)"
  git -C "$REPO" worktree add -q --detach "$worktree" HEAD
  # Cleanup on any exit: scratch daemons down, worktree removed.
  trap 'for h in "$scratch_root"/*; do [[ -d "$h" ]] && scratch_down "$h"; done; git -C "$REPO" worktree remove --force "$worktree" 2>/dev/null || true; rm -rf "$scratch_root" "$(dirname "$worktree")"' EXIT

  log "cycle start: worktree=$worktree scratch_root=$scratch_root"
  local protocol
  protocol="$(cat "$REPO/skills/jobs/overseer.md" 2>/dev/null || echo "Run the overseer protocol from the toolbox brain.")"

  # Hand judgment to claude. It reads prior experiments, proposes candidates,
  # drives this script's harness subcommands to A/B them, journals outcomes to
  # maintenance-audit via the scoped token, and — only for winners — edits the
  # worktree and commits with the 'overseer/' branch prefix.
  OVERSEER_TOKEN="$token" \
  OVERSEER_LIVE_ENDPOINT="$LIVE_ENDPOINT" \
  OVERSEER_AUDIT_BRAIN="$AUDIT_BRAIN" \
  OVERSEER_WORKTREE="$worktree" \
  OVERSEER_SCRATCH_ROOT="$scratch_root" \
  OVERSEER_BRAIND_BIN="$worktree/target/debug/braind" \
  OVERSEER_SELF="$(command -v brain-overseer || echo "$0")" \
  claude -p "$protocol" \
    --permission-mode dontAsk \
    --add-dir "$worktree" \
    --allowed-tools "mcp__brains__*,Read,Edit,Write,Bash(cargo:*),Bash(git:*),Bash(gh:*),Bash(brainctl:*),Bash(brain-overseer:*)" \
    || log "overseer runner exited non-zero (a null cycle is a valid outcome)"

  # Winner detection: a committed overseer/ branch in the worktree → PR it.
  local branch
  branch="$(git -C "$worktree" rev-parse --abbrev-ref HEAD 2>/dev/null || echo HEAD)"
  if [[ "$branch" == overseer/* ]] && [[ -n "$(git -C "$worktree" log --oneline "origin/$(default_branch)..HEAD" 2>/dev/null)" ]]; then
    git -C "$worktree" push -u origin "$branch" >&2 || die "push failed"
    gh pr create --repo "$(gh_repo)" --head "$branch" --label overseer \
      --title "overseer: $(git -C "$worktree" log -1 --format=%s)" \
      --body "Automated overseer candidate. A/B-tested on a clone; fitness Δ and the experiment record are in \`maintenance-audit\`. **Human merge is the gate — the overseer never merges.**" >&2 \
      && log "opened overseer PR from $branch" || die "gh pr create failed"
  else
    log "no winning candidate this cycle — no PR (null cycle journaled to $AUDIT_BRAIN)"
  fi
}

default_branch() { git -C "$REPO" symbolic-ref --quiet --short refs/remotes/origin/HEAD 2>/dev/null | sed 's#origin/##' || echo main; }
gh_repo() { git -C "$REPO" remote get-url origin 2>/dev/null | sed -E 's#(git@github.com:|https://github.com/)##; s#\.git$##'; }

# ── dispatch ─────────────────────────────────────────────────────────────────
cmd="${1:-cycle}"; shift || true
case "$cmd" in
  cycle)        cycle "$@" ;;
  mint)         mint_scoped "$@" ;;
  clone)        clone_brain "$@" ;;
  scratch-up)   scratch_up "$@" ;;
  scratch-down) scratch_down "$@" ;;
  metrics)      metrics "$@" ;;
  replay)       replay "$@" ;;
  evals-floor)  evals_floor "$@" ;;
  *) die "unknown subcommand: $cmd" ;;
esac
