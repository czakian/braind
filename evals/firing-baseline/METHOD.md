# R1 Firing Baseline — Frozen Method v1.0 (+ v1.1 + v1.2 correction addenda)

Frozen: 2026-11-27T01:36Z (before any rate was computed; only format-discovery
sample reads preceded this freeze). Item: plan/braind-hooks #3.
Probe: `probe.py` in this directory (sha256 recorded in counts.json).
Rerun (exact):
`python3 /tmp/firing-baseline/probe.py --start 2026-10-28T00:00:00Z --end 2026-11-27T00:00:00Z --out /tmp/firing-baseline`
Placement note: the pack asks to version the probe outside ephemeral scratch;
the dispatch fallback (detached-HEAD worktree, no branch to commit to cleanly;
stage/braind-hooks must not be touched) places it here and records path+sha256
in every metric record. Discrepancy noted for the orchestrator gate.

## Cohort (frozen)
- Window: session START in [2026-10-28T00:00:00Z, 2026-11-27T00:00:00Z) UTC (30 days).
- Start = first timestamped event in the decoded stream; fallbacks, in order:
  codex filename timestamp; agy history.jsonl min ts for the conversationId,
  then first in-step timestamp string; else file mtime (flagged `start_src=mtime`).
- Stores (onyx, read-only): claude `~/.claude/projects/**/*.jsonl`;
  codex `~/.codex/sessions/**/*.jsonl(.zst)` + `~/.codex/archived_sessions/*`;
  muse `~/.local/share/muse/sessions/2026/**/session.jsonl` ONLY
  (`.msp-view-*` mirrors excluded — they duplicate canonical sessions);
  agy `~/.gemini/antigravity-cli/conversations/*.{db,pb}` +
  `~/.gemini/antigravity-cli/history.jsonl` for timestamps/prompts.
- Session unit: claude one .jsonl file; codex one rollout file, deduped by
  session_meta session_id across sessions/+archived_sessions/ (first wins,
  dupes counted); muse one session.jsonl; agy one conversation uuid (.db
  preferred if a uuid exists as both .db and .pb, dupe counted).
- Stratum: `subagent` if claude path has /subagents/ or entries are
  isSidechain, muse path has /subagent/, codex session_meta thread_source or
  source indicates subagent, agy trajectory has parent_references rows or
  trajectory_type != the modal root value (recorded, best-effort); else `root`.
  PRIMARY rates use root; all-eligible rates are also reported.

## Decoded / unknown
- `decoded`: decoder extracted an ordered tool-call/message stream.
- `decoded_heuristic` (agy .db): tool name/args recovered from protobuf
  strings + exact SQLite status columns (no .proto schema on host).
- `unknown`: format opaque (agy .pb: high-entropy, no recoverable strings),
  decompression/parse fatal, or zero extractable events. Unknowns are NEVER
  counted as zero-braind.

## Eligibility (substantive session; independent of braind)
Eligible = decoded AND start in window AND >=1 user-authored prompt AND
>=1 non-brains WORK tool call. Neither criterion counts braind calls, so
braind cannot move a session across the eligibility boundary.
User-authored prompt per harness: claude `type=user`, not isMeta, content not
tool_result-only and not a local-command caveat, >=10 chars of text;
codex response_item message role=user with >=10 chars outside injected
<environment_context>/AGENTS blocks, or event_msg user_message;
muse >=1 runtime.user_intent.accepted (or a run started with a prompt);
agy >=1 history.jsonl entry for the conversationId, or >=1 step_type=101 step.

## Exposure (could brains have fired?)
- muse: runtime.mcp_tool_identity_catalog or active_tools lists a brains tool.
- codex: an additional_tools payload lists mcp__brains__think.
- claude/agy: any brains call proves exposure; otherwise looked for in a
  tool-catalog/system listing in the transcript; if not provable,
  exposure=unknown (reported, not assumed). Z is reported over eligible
  decoded (primary) and over provably-exposed eligible (secondary).

## Tool classification (frozen)
- BRAINS verbs: think, learn, relearn, forget, plan, state, query, discover,
  attach, detach, delete — under any spelling (mcp__brains__X,
  mcp__brains.X, brains.X, agy call_mcp_tool ServerName in {brains,braind}
  ToolName=X, codex nested tools.mcp__brains__X).
- ADMIN (exempt from WORK): claude {ToolSearch, AskUserQuestion, TodoWrite,
  EnterPlanMode, ExitPlanMode, Skill}; codex top-level {wait, sleep,
  wait_agent, list_agents, send_message, followup_task, spawn_agent,
  request_user_input, request_user_input_async, send_message_to_user_async}
  and nested {get_goal, update_goal, clock__curr_time, list_mcp_resources,
  list_mcp_resource_templates}; muse {write_todos, read_skill, get_goal,
  create_goal, update_goal, report_progress, work_status, subagent_*,
  cron_*}; agy {manage_task, ask_question, notify_user}.
- WORK: every other tool call (file read/search/edit/write, shell, web,
  non-brains MCP, serena, etc.).

## Metrics (per harness; denominators always printed)
Order = stream order of tool-call starts. A "batch" = one assistant message
(claude), one exec custom_tool_call (codex, nested calls expand in textual
order), one muse tool_batch start sequence (stream order), one agy step idx.
- Z: zero BRAINS calls attempted. Z_rate = Z / eligible_decoded_root.
- T: first BRAINS think starts strictly before the first WORK call
  (call-level). T_rate = T / eligible_decoded_root.
  Sensitivity: T_strict_batch excludes think+first-work in the same batch;
  T_success requires that think to have succeeded.
- L: >=1 successful learn or relearn. Success: claude paired tool_result
  is_error falsy; muse paired terminal outcome.kind=completed; agy step
  status=3 AND error_details IS NULL; codex PROXY — the paired exec output
  is a completed (not failed) script; codex L is always labelled L_proxy.
  L_rate = L / eligible_decoded_root. Also L_attempt (any learn/relearn call)
  and L_success_unknown (attempted, success undeterminable).
- Also reported: think_anywhere, any_brains (=1-Z), per-verb totals,
  eligible/decoded/unknown/ineligible/out-of-window counts.

## Validation (before publishing rates)
Per harness, label up to 4 real traces — (a) brains success incl. learn,
(b) failed brains call, (c) nested/subagent, (d) zero-braind — and check
probe classification against independent manual grep/reads. Results in
VALIDATION.md. A category absent on this host is stated as absent.
Unit fixtures: test_probe.py (synthetic mini-transcripts per harness).

## Empty-brain creation audit
Brains from ~/.braind/catalog.sqlite (record_count/item_count AS OF
meta.last_full_scan — derived, can be stale: at freeze time plan/braind-hooks
showed 0/0 while records+items demonstrably exist) cross-checked with on-disk
~/.braind/brains/** store birth times. Judged per charter: creation events
(seeded in first session) not raw totals; a seeded 1-record brain is fine.
Pre-v1 creation times were lost at import, so creation-event judgement is
only sound for brains born after the v1 cutover; the rest is an inventory
of <=1-record brains. Daemon journal: systemd braind.service journal was
grepped for verb-level lines (none found at freeze time) — it cannot
enumerate zero-call sessions and at most corroborates activity volume.

## Prospective matched sample (where history is inadequate)
Adequacy bar (frozen): >=30 eligible decoded ROOT sessions in window AND
exposure provable for >=50% of them, else historical coverage is inadequate
for that harness. For inadequate harnesses the matched prospective sample is:
the first 50 eligible decoded root sessions starting on/after
2026-11-27T00:00:00Z (or 30 days, whichever comes first), same probe, same
definitions, matched on stratum (root-only primary) — rerun with
`--start 2026-11-27T00:00:00Z --end <start+30d>`.

## v1.1 correction addendum (2026-11-27, item 3 REOPENED)

R1 was reopened after milestone review `codex-20261127-030519-a22a`
reproduced decoder/method defects in v1.0. v1.0 files in
`/tmp/firing-baseline` (probe sha256 adee3fd3…) stay frozen provenance;
v1.1 lives in `/tmp/firing-baseline-v11` (sha256 in its counts.json).
Rerun (exact): `python3 /tmp/firing-baseline-v11/probe.py --start 2026-10-28T00:00:00Z --end 2026-11-27T00:00:00Z --out /tmp/firing-baseline-v11`
Tests: `python3 -m unittest test_probe` in that directory (22 tests).

Corrections (each landed test-first):
1. Codex tool discovery: an `exec` with no nested `tools.*` call whose
   input references `ALL_TOOLS` (e.g. `text(ALL_TOOLS.filter(...))`) is
   category `discovery`, not WORK (the ToolSearch analogue). Headline
   sensitivity `T_discovery_adjusted` (+ strict-batch variant) ignores
   discovery as first-work; v1 `T`/`T_strict_batch` fields keep v1
   semantics (discovery counts as work) and eligibility keeps the v1
   denominator (work+discovery >= 1).
2. Claude batches group by assistant `message.id` (one message spans
   multiple JSONL rows; id-less rows fall back to per-row batches).
   `T` (call order) and `T_strict_batch` are published separately.
3. Agy tool names are read length-delimited (protobuf field2 after the
   field1 call_id), so the next field's tag byte (0x32) no longer bleeds
   into names (`call_mcp_tool2`, `read_file2`, …). Unresolved
   `call_mcp_tool` steps reconcile against the sibling
   `brain/<uuid>/.system_generated/logs/transcript_full.jsonl` planner
   batches — pairs are consumed only within the current planner batch
   (planner/DB counts diverge in mega-sessions); still-unresolved steps
   stay category `unknown`, never WORK and never brains.
4. Codex `L_proxy` success requires the terminal `Script completed`
   marker. `aborted…` outputs are failures; any other unrecognized or
   empty output is success-unknown (`L_success_unknown`), never success.
5. Muse prospective sample is enforced: eligible decoded roots are
   ordered by start (tie-break session_id, path), the first
   `--prospective-limit` (default 50) are selected, and their session
   IDs are emitted in counts.json (`prospective_first50`) and flagged
   in sessions.csv (`in_prospective_first50`).

Also added: a `subagent_only` stratum block per harness (the v1 summary's
"subagent files carry claude L at 42.9%" was the roots+subagents combined
rate; subagent-only is reported explicitly now).

Cohort drift note: the agy (and muse scan) stores are live. Between the
v1.0 run (2026-11-27T01:45Z) and the v1.1 rerun, agy conversations from
Nov 26-27 grew and new files appeared, so the agy in-window denominator
is not byte-identical to v1.0 even at the same window. Claude/codex/muse
primary denominators are unchanged.

## v1.2 correction addendum (2026-11-27, remaining a22a findings)

v1.1 in `/tmp/firing-baseline-v11` stays frozen. v1.2 lives in
`/tmp/firing-baseline-v12` (0700; probe sha in counts.json). Rerun (exact):
`python3 /tmp/firing-baseline-v12/probe.py --start 2026-10-28T00:00:00Z --end 2026-11-27T00:00:00Z --out /tmp/firing-baseline-v12`
Tests: `python3 -m unittest test_probe` in that dir (35 tests).

1. **Agy fixed membership + stable starts.** The v1→v1.1 denominator shift
   (234→231) was start drift: the in-step regex start moved later as three
   live mega-sessions (107b4562…, 477bda41…, fc345945…) grew, crossing the
   window end. v1.2 start = first `created_at` in the sibling
   `transcript_full.jsonl` (`start_src=transcript_full`; append-only, cannot
   drift), falling back to history/stream/mtime. Headline agy rates are the
   FIXED-MEMBERSHIP join: current decoder flags joined by `session_id` to
   the frozen v1 roster (`agy_v1_roster.json`, 234 ids from
   `/tmp/firing-baseline/sessions.csv`), denominator always 234, missing ids
   named. The ordinary window block is still reported for comparison.
2. **Codex L_proxy header-before-payload.** Success is classified from the
   harness status HEADER (first non-empty output line) only:
   `Script completed`→success, `Script failed`→failure,
   `Script running…`→unknown, aborted-header→failure, else unknown.
   Payload text quoting `Script completed` can no longer flip a
   failed/running exec (fixtures in test_probe.py).
3. **Probe-computed prompt strata (claude+codex).** From captured authored
   user-prompt text: `review_prompted` (independent-reviewer role header),
   `think_prescribed`, `write_restricted` (explicit ban on learn/relearn/
   forget or plan/state writes, incl. the "unless the brief explicitly
   authorizes it" clause), `write_authorized` = POSITIVE explicit learn
   authorization detected and operative (neither flag = no directive
   detected; undetected restriction is not authorization), plus
   `file_write_restricted`. Sessions.csv carries the flags; counts.json
   reports `prompt_strata_root` blocks (each denominator = eligible roots
   in that stratum) including the review×write cross. Muse/agy strata are
   not computed (no prompt-text capture in those decoders).

## v1.3 correction addendum (a22a turn-3 F1, 2026-11-27)
Strata now classify OPERATIVE authored instructions only: claude
isCompactSummary rows are generated summaries and are excluded from authored
prompt capture (eligibility + strata; codex `compacted` rows were never
captured as user messages). write_restricted requires the negator to govern
learn/relearn/forget (or plan/state writes) within a few words, so a
hyphenated identifier (engine-never-calls-tools) or a quoted rejected rule
spanning to a later permitted "/learn" no longer counts; an explicit
unconditional learn authorization after a restriction supersedes it.
think_prescribed also fires on an imperative bare /think (e.g. "/think
about ...") but not on a quoted "`/think` rule" mention. Hand-verification
of all 11 non-review eligible roots (6 claude + 5 codex) against authored
prompts: zero are write-restricted; claude 4b214f2e ("/learning these
decisions as we go") and 7041b738 ("save /learn") were the two v1.2 false
positives. Residual fix (same addendum): `write_authorized` is no longer
the complement of restricted — it requires a POSITIVE explicit learn
authorization; neither flag = no directive detected (`write_no_directive`
block). Hand-verified three-way split of the 11: positively authorized
claude 4 (0370d5bd "You may learn", 2b0018a3, 4b214f2e, 7041b738; L 3/4)
+ codex 2 (01a1a545, 01a20fdd; L 2/2); no-directive claude 2 + codex 3
(L 0/5). The 500k authored-text head-cap was removed (7041b738's
"save /learn" sits at authored offset ~783k). Only flag diffs vs v1.2 on the frozen window: those two roots
write_restricted True->False (plus 3 subagent sidechains sharing their
session ids), and think_prescribed False->True for claude 2b0018a3 and
codex 01a1a545/01a20fdd (all hand-confirmed /think directives). 49 unit
tests (14 new v1.3 cases distilled from the real excerpts).
Rerun: python3 /tmp/firing-baseline-v13/probe.py --start 2026-10-28T00:00:00Z --end 2026-11-27T00:00:00Z --out /tmp/firing-baseline-v13/out
