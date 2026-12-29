#!/usr/bin/env bash
# Install braind's pi client: the pi package in this directory
# (session-start pointer extension, eleven skills, braind-agent)
# via `pi install` from the local path. Idempotent: `pi install`
# reconciles the local source, so rerun this after pulling a change
# to the extension, a skill, or the agent.
#
# MCP servers are NOT registered here: the repo's root install.sh
# registers `brains` (+ `braind-decide`, `braind-prove-rs`, `lean4`)
# for pi when the CLI is present (register_harness pi branch).
#
#   clients/pi/install.sh [--dry-run]
#   clients/pi/install.sh --uninstall [--dry-run]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DRY=0
UNINSTALL=0

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) echo "pi install: unknown option $1" >&2; exit 2 ;;
  esac
done

command -v pi >/dev/null 2>&1 || { echo "pi install: \`pi\` not found on PATH (install pi first: curl -fsSL https://pi.dev/install.sh | sh)" >&2; exit 2; }

if [ "$UNINSTALL" = 1 ]; then
  if [ "$DRY" = 1 ]; then
    echo "  would run: pi remove $ROOT"
  else
    pi remove "$ROOT"
  fi
  exit 0
fi

if [ "$DRY" = 1 ]; then
  echo "  would run: pi install $ROOT"
else
  pi install "$ROOT"
fi
