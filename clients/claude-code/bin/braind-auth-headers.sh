#!/usr/bin/env bash
# headersHelper for the plugin's MCP server: print the bearer header as a
# JSON object, reading the token from the braind home at connect time —
# nothing is stored in the plugin. BRAIND_HOME overrides ~/.braind.
set -euo pipefail
home="${BRAIND_HOME:-$HOME/.braind}"
token_file="$home/token"
if [[ ! -r "$token_file" ]]; then
  echo "braind: no token at $token_file (is the daemon installed? BRAIND_HOME?)" >&2
  exit 1
fi
token="$(tr -d '[:space:]' <"$token_file")"
printf '{"Authorization": "Bearer %s"}\n' "$token"
