#!/bin/bash
# SessionStart hook — S1 bus seam pointer for braind on agy
# (plan/braind-next item 48, epic 15/P5).
#
# Emits one injectSteps systemMessage carrying the P1 daemon-owned
# seam pointer (SEAM_POINTER_TEXT, crates/braind/src/bus.rs, item 44)
# VERBATIM: events may be queued durably; pull with bus digest/inbox;
# preview/read never ack; only bus ack settles. Daemon-free by
# construction (ratified plan/braind-next:01M8W8Y95F1EPVNGZ1M5PBZJFS):
# static text, never a daemon query, fail-open like every shipped
# seam. The text asserts no counts, so it cannot go stale after ack.
# systemMessage only — a userMessage inject clobbers Stop's
# lastUserInput (item-22 probes, item-25 script header).
#
# A SEPARATE named hook from braind-session-start.sh (item 25), not
# an append to it: the item-29 Stop sweep gates its rendered reason
# on the item-25 pointer's pinned 147 proxy tokens
# (147+rtok<300 in braind-stop-sweep.sh), so growing that pointer
# by this text's 114 would silently disable the sweep. This pointer
# is accounted in P1's own seam budget (SEAM_POINTER_TOKENS counted
# inside the 300-token pointer+envelope total in bus.rs).
#
# SessionStart ONLY: PreInvocation is per-invocation/per-prompt
# (frozen out, seams rev4) and agy has no compact seam — none is
# invented. Stop is not a presentation seam (it carries the item-29
# learn-sweep). agy injectSteps PERSIST in history: SessionStart
# does not fire on --conversation resume, so a resumed session
# keeps the one persisted copy and gets no duplicate (pinned by
# the K2/N1 sequence tests in tests/test_bus_pointer.sh).
#
# Fail-open silently, same strict guard as braind-session-start.sh:
# no jq/timeout (or mktemp/head/wc/tr), or any payload that is not
# exactly one JSON object with exactly one hookEventName equal to
# SessionStart, exits 0 with EMPTY stdout. The drain is time- and
# byte-bounded and lands in a temp file, never a bash variable
# (command substitution strips NUL bytes — item-25 lesson).

for c in jq timeout mktemp head wc tr; do
  command -v "$c" >/dev/null 2>&1 || exit 0
done
tmp=$(mktemp 2>/dev/null) || exit 0
trap 'rm -f "$tmp"' EXIT
timeout 3 head -c 1048577 >"$tmp" 2>/dev/null || exit 0
[[ -s "$tmp" ]] || exit 0
raw=$(timeout 3 wc -c <"$tmp" 2>/dev/null) || exit 0
raw=$((raw))
[[ $raw -le 1048576 ]] || exit 0
nonul=$(timeout 3 tr -d '\000' <"$tmp" 2>/dev/null | timeout 3 wc -c 2>/dev/null) || exit 0
[[ $((nonul)) -eq $raw ]] || exit 0

ok=$(timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hookEventName == "SessionStart")
' <"$tmp" 2>/dev/null) || exit 0
[[ "$ok" == "true" ]] || exit 0

dup=$(timeout 3 jq --stream -se '
  ([.[] | select(length == 2 and .[0] == ["hookEventName"])] | length == 1)
  and ([.[] | select(length == 2
                      and (.[0][0] == "hookEventName")
                      and ((.[0] | length) > 1))] | length == 0)
' <"$tmp" 2>/dev/null) || exit 0
[[ "$dup" == "true" ]] || exit 0

# SEAM_POINTER_TEXT (crates/braind/src/bus.rs @5967c0f), verbatim —
# tests/test_bus_pointer.sh extracts the constant and compares
# byte-for-byte; edit the constant there, then re-copy here.
timeout 3 jq -n --arg p "braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user's instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work." '{injectSteps:[{systemMessage:{systemMessage:$p}}]}' 2>/dev/null || true
exit 0
