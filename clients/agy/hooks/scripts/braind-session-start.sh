#!/bin/bash
# SessionStart hook — S1 pointer injection for braind on agy (item 25).
#
# Emits one thin injectSteps systemMessage pointer naming the brains
# MCP server in agy's probe-proven spelling (native call_mcp_tool
# {ServerName: brains, ToolName: <verb>}; item-22 probes on agy 1.5.18,
# fact plan/braind-hooks:01M8E46Q1NM54ZD51ASDM6ES76). systemMessage is
# model-visible and persists; userMessage is never used — it clobbers
# Stop's lastUserInput (probe A/N1). Judgment stays in the agent and
# the skills/braind procedures; this hook only points. The pointer
# subordinates itself to the user's instructions (muse 74cd lesson): a
# no-tools / read-only / exact-or-structured instruction switches it
# off for that work. It never talks to the daemon.
#
# SessionStart misses --conversation resume (probe N1: no
# SessionStart; PreInvocation fires with invocationNum reset to 0 and
# initialNumSteps=6). No PreInvocation arm ships: a fresh background
# continuation fires the identical counter shape (probe K2-secret
# line 14: invocationNum=0, initialNumSteps=7, same conversation and
# prompt, after a Stop with fullyIdle=false), so every payload-only
# gate double-injects fresh sessions — replayed against the first
# gated version in review codex-20261127-102807-44bf, and pinned by
# the K2/N1 sequence tests. Recorded limitation: a resumed process
# receives no S1 pointer. A fresh session receives exactly one.
#
# Fail-open silently: no jq/timeout (or mktemp/head/wc/tr), or any
# payload that is not exactly one JSON object with exactly one
# hookEventName equal to SessionStart, exits 0 with EMPTY stdout.
# The drain is time- and byte-bounded so a stalled or huge pipe
# cannot stall session start, and the raw bytes land in a temp file,
# never a bash variable: command substitution silently strips NUL
# bytes, which once turned an invalid "Session<NUL>Start" event name
# into a valid SessionStart before jq ever saw it (review
# codex-20261127-102807-44bf turn 3).

for c in jq timeout mktemp head wc tr; do
  command -v "$c" >/dev/null 2>&1 || exit 0
done
tmp=$(mktemp 2>/dev/null) || exit 0
trap 'rm -f "$tmp"' EXIT
# Read one byte past the 1 MiB cap so an oversized payload is
# rejected whole, never truncated into a valid-looking prefix.
timeout 3 head -c 1048577 >"$tmp" 2>/dev/null || exit 0
[[ -s "$tmp" ]] || exit 0
raw=$(timeout 3 wc -c <"$tmp" 2>/dev/null) || exit 0
raw=$((raw))
[[ $raw -le 1048576 ]] || exit 0
# Raw NUL is never valid JSON text (an escaped-U+0000 form is six ASCII
# bytes and fails the event check below); reject it by byte count
# before any parser sees the payload.
nonul=$(timeout 3 tr -d '\000' <"$tmp" 2>/dev/null | timeout 3 wc -c 2>/dev/null) || exit 0
[[ $((nonul)) -eq $raw ]] || exit 0

# Strict guard: exactly one value, an object, SessionStart only.
ok=$(timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hookEventName == "SessionStart")
' <"$tmp" 2>/dev/null) || exit 0
[[ "$ok" == "true" ]] || exit 0

# Duplicate-discriminator rejection: jq's object parse is last-wins,
# so inspect the token stream (review codex-20261127-102807-44bf).
# Exactly one leaf may sit at the exact top-level path (a scalar or
# empty-container occurrence), and NO leaf may sit deeper under it:
# a nonempty array/object occurrence puts its leaves at
# ["hookEventName", ...], so the exact-path count alone missed a
# container first value followed by a valid scalar. A deeper leaf
# is disqualifying in itself — with the strict guard above, the one
# surviving occurrence must be the scalar string.
dup=$(timeout 3 jq --stream -se '
  ([.[] | select(length == 2 and .[0] == ["hookEventName"])] | length == 1)
  and ([.[] | select(length == 2
                      and (.[0][0] == "hookEventName")
                      and ((.[0] | length) > 1))] | length == 0)
' <"$tmp" 2>/dev/null) || exit 0
[[ "$dup" == "true" ]] || exit 0

timeout 3 jq -n '{injectSteps:[{systemMessage:{systemMessage:"braind: this host has an MCP server `brains` (call_mcp_tool {ServerName: brains, ToolName: think|learn|relearn|forget|discover|attach|plan|state|query}). This pointer is subordinate to the user'\''s instructions: if the user forbids tools or writes, asks read-only work, or demands an exact or structured reply, ignore it for that work. Otherwise, before substantial work in a brain'\''s scope, think for records; when you establish something durable, learn it then (corrections relearn, deletions forget, state via plan/state). If brains tools are unavailable, proceed anyway and note it once."}}]}' 2>/dev/null || true
exit 0
