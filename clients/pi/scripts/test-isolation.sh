#!/usr/bin/env bash
# Run the root installer suites with an inherited Pi profile and a fail-loud
# "real" pi behind their stubs. Neither may ever be reached.
set -euo pipefail
clients="$(cd "$(dirname "$0")/../.." && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p "$scratch/bin" "$scratch/profile"
printf '%s\n' '{"mcpServers":{},"sentinel":true}' >"$scratch/expected"
cp "$scratch/expected" "$scratch/profile/mcp.json"
cat >"$scratch/bin/pi" <<'STUB'
#!/bin/sh
touch "$PI_TEST_TRAP"
exit 1
STUB
chmod +x "$scratch/bin/pi"
for suite in agents/test_install.sh braind-md/test_install.sh test_multi_harness_install.sh; do
  echo "Running $suite"
  PATH="$scratch/bin:$PATH" PI_CODING_AGENT_DIR="$scratch/profile" PI_TEST_TRAP="$scratch/called" \
    bash "$clients/$suite"
  test ! -e "$scratch/called"
  cmp "$scratch/expected" "$scratch/profile/mcp.json"
  test "$(ls -A "$scratch/profile")" = mcp.json
done
echo 'Inherited Pi profile and CLI untouched'
