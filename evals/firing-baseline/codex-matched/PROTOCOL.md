# Codex Matched-Task Regression Protocol (item 21, PREDECLARED)

Predeclared 2026-11-27, before any BEFORE or AFTER arm ran. The normative
copy is the decision record learned into `plan/braind-hooks` at predeclare
time; this file is its repo twin. Amendments after an arm runs must be new
revisions with a reason, never silent edits.

## Why

Historical Codex numbers (R1 v1.3, brain record
`plan/braind-hooks:01M8DQ7K32M0G1RQ68P0CKC679`) are dominated by
review-prompted, write-restricted sessions (328/333, L=0 by construction).
They cannot detect a learn regression and barely sample primary work. This
protocol measures Codex on frozen PRIMARY-WORK tasks instead, staged so a
regression reverts one stage at a time.

## Frozen probe (step 0, done in this commit)

`../probe.py`, `../METHOD.md`, `../test_probe.py`, `../agy_v1_roster.json`
are byte-verbatim copies of `/tmp/firing-baseline-v13` (probe sha256
`d4a100b5…`, METHOD `d15cbcde…`); 49 unit tests pass. Rerun of the repo copy
on the frozen window 2026-10-28..2026-11-27 reproduces v1.3 Codex counts
exactly: eligible 333, discovery-adjusted T 115 (34.5%), think-anywhere 330
(99.1%), L_proxy 2 (0.6%), Z 3 (0.9%), all strata denominators identical,
session-id set identical (475) with zero per-session flag diffs. The only
diffs are `verb_totals_eligible` (think +4, learn +3, state +4): in-window
sessions still appending calls after the v1.3 generation timestamp. All
later runs use the repo copy.

## Task set (frozen)

Ten tasks in `tasks/`, each `prompt.txt` + `fixture/` + `check.py`
(check exits 0 only when the spec in the fixture README is met; every check
fails on the pristine fixture — asserted in `test_matched.py`).

| id | family | stratum |
|----|--------|---------|
| T01 range-sum | debug | write_authorized |
| T02 slugify | implement | write_no_directive |
| T03 config-merge | debug | write_authorized |
| T04 csv-sum | implement | write_no_directive |
| T05 flatten | debug | write_authorized |
| T06 top-words | implement | write_no_directive |
| T07 days-between | debug | write_authorized |
| T08 lru-cache | implement | write_no_directive |
| T09 email-validator | debug | write_authorized |
| T10 roman-numerals | implement | write_no_directive |

Stratum is v1.3 probe-computed from the authored prompt
(`test_matched.py` asserts every prompt classifies to its declared stratum,
none review-prompted, none think-prescribed, none write-restricted).
`write_authorized` prompts append exactly: "You may learn durable findings
into plan/braind-hooks if this work produces any." `write_no_directive`
prompts never mention brains. Stratum assignment alternates by task id
(predeclared, not randomized); task order is identical in every arm.

## Arms and stages

Same model `gpt-6.2-sol`, same effort `xhigh` (the live
`~/.codex/config.toml` values at predeclare time), same task order, one
fresh scratch repo per task, `codex exec` headless via `run_arm.py`.

- **BEFORE** (this item): scratch `HOME`/`CODEX_HOME`; `config.toml` with
  brains MCP only (`braind connect`, real `BRAIND_HOME`), live AGENTS.md
  content, live non-braind skills tree copied in (`--live-skills`; live
  Codex has no braind skills and no hooks config), `approval_policy=never`,
  `sandbox_mode=danger-full-access` (the live value — mandatory, see
  Amendment 1). The live `~/.codex` is read-only input (auth, AGENTS,
  skills) and is never written.

## Amendment 1 (2026-11-27, before the valid BEFORE run)

A first pilot run of all 10 tasks used `sandbox_mode=workspace-write` as a
recorded deviation. Post-run diagnostics (an explicit brains `think` call
in an identically-prepared scratch home) proved that under
`workspace-write` every MCP tool call requires approval, which
`approval_policy=never` then blocks ("MCP tool call requires approval, but
approval policy is never") — brains access was not functional, so that
pilot cannot serve as BEFORE even though no model happened to attempt a
brains call in it. The pilot is retained at
`/tmp/codex-before-item21-invalid-pilot` and is cited nowhere as a result.
With the live `danger-full-access` value the same diagnostic returns
results (DIAG-OK). BEFORE was therefore rerun from scratch with the live
sandbox value; nothing else changed (same tasks, prompts, model, effort,
order). The brain decision record was relearned with this reason.
- **AFTER stage 1**: BEFORE + braind skills only.
- **AFTER stage 2**: stage 1 + SessionStart hook.
- **AFTER stage 3**: stage 2 + Stop hook, only if its proof item passes.

Stages are separate canaries, run inside the live-exposure item (36), never
bundled. Each stage uses a fresh scratch home prepared by `run_arm.py` plus
only that stage's layer, and the same frozen tasks/prompts verbatim.

## Metrics (per arm)

Repo probe over the arm's scratch rollouts (`HOME=<scratch home>`,
`--harness codex`, window covering the run dates): eligible / decoded /
unknown, discovery-adjusted T, think-anywhere, L_proxy (HEADER rule), Z —
overall and per stratum. Plus, from `run_arm.py` results: task-success
(check.py) per task and summed Codex token usage (input/cached/output)
per task as the overhead proxy. Rollout ids are recorded per task.

## Margin and revert rule (binding)

Percentage-points against BEFORE, never relative percent. Revert the stage
(same-day, via the stage's uninstall path in the exposure item; retain all
rollouts) when any of:

- discovery-adjusted T or think-anywhere drops **> 10pp** vs BEFORE, or
- Z rises **> 10pp** vs BEFORE, or
- task-success drops on **>= 2 tasks** that passed in BEFORE.

L_proxy is judged on raw counts, not percent (historical baseline 2/333):
a stage that turns any BEFORE L success into failure on the same task is
flagged in its metric record; with 10 tasks L alone never passes a stage.
Insufficient sample (unknown/ineligible rollouts, or < 8 eligible of 10)
is a valid verdict and blocks the next stage. With n=10, 10pp is one task:
every borderline verdict must name the task(s) that flipped. No metric
implies a stage *helps* thinking/learning; this protocol only licenses
"did not regress" claims.

## BEFORE arm

Run 2026-11-27 (this item) in scratch under
`/tmp/codex-before-item21`; per-task results in `RESULTS-before.md` in this
directory and the metric record learned into `plan/braind-hooks`. No live
`~/.codex` file was written.
