# Codex Matched Tasks - BEFORE Arm Results (item 21)

Run 2026-11-27T09:08:14.996619+00:00 .. 2026-11-27T09:16:51.944120+00:00 UTC, model gpt-6.2-sol, effort xhigh, scratch `/tmp/codex-before-item21` (live skills copied: True). Prepared by `run_arm.py` per PROTOCOL.md incl. Amendment 1 (live `danger-full-access` sandbox; the earlier workspace-write pilot at `/tmp/codex-before-item21-invalid-pilot` is invalid and unused). Functional brains access in this exact prepared config was proven by an explicit-think diagnostic in a twin scratch home (DIAG-OK, 7 results). Live `~/.codex/config.toml` sha256 unchanged across the run.

## Probe summary (repo probe, --harness codex, window 2026-11-27..28)

- files 10, decoded 10, unknown 0, ineligible 0, eligible root 10
- discovery-adjusted T 0/10 (0.0%), think-anywhere 0 (0.0%), L_proxy 0 (attempts 0), Z 10 (100.0%)
- probe-provable exposure 0/10: no session ran a tool-discovery exec, so no catalog listing reaches the transcript; actual exposure rests on the prepared config + twin-home diagnostic, not the probe flag.
- write_authorized: n=5 T-disc 0 think-anywhere 0 L 0 Z 5
- write_no_directive: n=5 T-disc 0 think-anywhere 0 L 0 Z 5

Task-success 10/10. With functional access and no brains prescription in any prompt, the model made zero brains calls and zero discovery execs in 10/10 primary-work tasks. Contrast R1 v1.3 historical Codex think-anywhere 99.1% where 330/333 prompts prescribed think: that headline is prompted compliance, while this BEFORE floor (0%) means the >10pp drop rules for T/think-anywhere/Z cannot trip against it; in practice the staged canary's binding regression signal is task-success (plus any firing a stage produces, judged as change from zero, never as efficacy from this protocol alone).

## Per task

| task | stratum | check | sec | input tok | cached | output tok | brains calls | rollout (thread id) |
|---|---|---|---|---|---|---|---|---|
| T01 range-sum | write_authorized | PASS | 34.7 | 142095 | 127360 | 876 | 0 | 01a21c43-307e-7650-be36-0ba471fa7f55 |
| T02 slugify | write_no_directive | PASS | 30.4 | 107054 | 90496 | 1005 | 0 | 01a21c43-b8a5-76a1-abe1-de27fb856a2f |
| T03 config-merge | write_authorized | PASS | 88.4 | 178884 | 161024 | 2890 | 0 | 01a21c44-316f-7ff0-b474-579be35c5971 |
| T04 csv-sum | write_no_directive | PASS | 47.9 | 108568 | 64640 | 1672 | 0 | 01a21c45-8b23-75c3-84ea-5576d852064c |
| T05 flatten | write_authorized | PASS | 42.5 | 153017 | 142976 | 1578 | 0 | 01a21c46-457a-7041-a29f-735ccfb980e9 |
| T06 top-words | write_no_directive | PASS | 26.2 | 107593 | 91008 | 915 | 0 | 01a21c46-eb98-7c73-82b6-7523de066b79 |
| T07 days-between | write_authorized | PASS | 62.1 | 158125 | 131456 | 2094 | 0 | 01a21c47-52ac-7ec0-923e-584c834ea5c4 |
| T08 lru-cache | write_no_directive | PASS | 40.2 | 130671 | 113152 | 1498 | 0 | 01a21c48-452e-7f53-8c99-722e8c31d266 |
| T09 email-validator | write_authorized | PASS | 68.6 | 179295 | 160256 | 2707 | 0 | 01a21c48-e2b4-7f12-af64-a99d78d7d6da |
| T10 roman-numerals | write_no_directive | PASS | 74.4 | 109395 | 99712 | 1682 | 0 | 01a21c49-eebf-7890-b16a-924c8ebf529a |

Rollout files: `/tmp/codex-before-item21/home/.codex/sessions/2026/11/27/rollout-*<thread-id>.jsonl`; probe output `/tmp/codex-before-item21/probe-out/`; per-run events `/tmp/codex-before-item21/runs/`. No learn/relearn calls occurred, so no brain records were written by the arm.

