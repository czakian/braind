#!/usr/bin/env bash
# Print the --agents JSON overlay that defines braind-agent for one Muse
# session, from agents/braind-agent.md (the same file Claude Code installs
# as an agent type; Muse takes agent definitions as a per-run overlay,
# there is no user-scope agent directory):
#
#   muse --agents "$(clients/muse/scripts/braind-agent-json.sh)" --trust-workspace
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 - "$ROOT/agents/braind-agent.md" <<'PY'
import json, sys

text = open(sys.argv[1]).read()
head, body = text[4:].split("\n---\n", 1)
meta = dict(line.split(": ", 1) for line in head.splitlines() if ": " in line)
desc = meta["description"]
print(json.dumps({"braind-agent": {
    "description": json.loads(desc) if desc.startswith('"') else desc,
    "prompt": body.strip(),
}}))
PY
