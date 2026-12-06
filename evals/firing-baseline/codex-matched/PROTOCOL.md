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

`../probe.py`, `../METHOD.md`, `../agy_v1_roster.json` are byte-verbatim
copies of `/tmp/firing-baseline-v13` (probe sha256 `d4a100b5…`, METHOD
`d15cbcde…`); `../test_probe.py` is verbatim except its trailing blank
line, removed at the item-21 gate so `git diff --check` is clean (see
`../README.md`); 49 unit tests pass. Rerun of the repo copy on the frozen
window 2026-10-28..2026-11-27 reproduces v1.3 Codex counts exactly:
eligible 333, discovery-adjusted T 115 (34.5%), think-anywhere 330
(99.1%), L_proxy 2 (0.6%), Z 3 (0.9%), all strata denominators identical,
session-id set identical (475) with zero per-session flag diffs.

Drift provenance (corrected 2026-11-27, review
`codex-20261127-182803-4139`; frozen counts unchanged). Three distinct
classes, never conflated: (a) WINDOWED counts — headlines and
`verb_totals_eligible`, filtered to the window in `summarize`; these can
only move when in-window sessions keep appending (morning rerun
2026-11-27: think +4, learn +3, state +4 vs v1.3). (b) SCAN-WIDE counts —
`top_tool_names`, accumulated by every harness scanner over all parsed
sessions BEFORE the window filter (`probe.py` toolname counters in each
`scan_*`); which sessions reach the parser is set by a per-harness
prefilter, so scan-wide drift is NOT uniform across harnesses (corrected
2026-12-03, review `codex-20261203-045432-b7f6`). Codex
(`scan_codex`): a rollout whose timestamped filename
(`rollout-<date>T<hh>-<mm>-<ss>-<id>.jsonl[.zst]`) falls outside the
window is skipped BEFORE parsing, so out-of-window Codex sessions with
recognized names cannot move Codex tool totals at all (only
unrecognized filenames are parsed window-blind); all 475 Codex rows in
both retained CSVs carry recognized timestamped names with an identical
session-id set, so the morning-rerun Codex change (`exec_command`
161991 → 162118) came from changed contents within the same scanned
cohort, not new sessions. Claude (`scan_claude`) prefilters only on
file mtime before the window start and parses post-window sessions;
Muse (`scan_muse`) walks every `session.jsonl` in its session store
with no filename or mtime prefilter at all and likewise parses
post-window sessions, so post-window population growth IS a valid
explanation there (evening gate: 117 post-window Muse sessions with
6435 calls). Scan-wide drift
is expected population/content change, not decoder drift. (c) LIVE AUDIT METADATA — `generated_at`, absolute
probe/roster paths, the empty-brain audit catalog and Agy reconciliation
totals, which describe the machine at rerun time. All later runs use the
repo copy.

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
- **AFTER stage 1**: BEFORE + braind skills+agent (item 36 / installer
  item 33 default; reconciled in Amendment 2 — earlier wording here said
  "skills only").
- **AFTER stage 2**: stage 1 + SessionStart hook (installer `--hooks`).
- **AFTER stage 3**: stage 2 + Stop hook (`--hooks --stop-hook`), only if
  its proof item passes.

Stages are separate canaries, run inside the live-exposure item (36), never
bundled, same frozen tasks/prompts verbatim. Reconciled with item 36 in
Amendment 2: `run_arm.py` scratch runs are the PRE-FLIGHT (they prove the
layered config drives the tasks and snapshot what was active); the
binding stage measurement runs on the live, owner-trusted configuration
per item 36, where a scratch run cannot establish that a live hook fired.

## Amendment 2 (2026-11-27, after review codex-20261127-182803-4139, before any AFTER arm)

No frozen prompt, fixture or count changed; no model arm rerun.

1. **Pinned BEFORE inputs.** `pinned-before-inputs.json` records the
   effective BEFORE inputs: AGENTS.md sha256
   `4364f700fcd49e70988d5773f4d78e48a4423b7031b5ddc62dcc14df5ed27a70` and
   the non-braind skills tree (105 files, aggregate sha256
   `d426bf9e3dc811212709cdccf731afa6e42d3082ad4ede386c8f4df97e92c79b`,
   per-file hashes in the pin). `run_arm.py` prepare verifies its sources
   (live by default, or `--agents-file`/`--skills-dir`) against the pin
   BEFORE writing anything and refuses with the differing hashes/paths on
   mismatch. Live `~/.agents/AGENTS.md` is now
   `79697dbafa1b15ef4bb7bbfa400ef2bb26f046ef32ad4301722d3835ebefeeb8`
   (its new brains-search directive postdates BEFORE), and the live skills
   tree has also moved (`.system` churn), so a scratch arm prepared from
   live today is refused — correctly: it would change instructions and
   stage together. Scratch comparisons must use pinned inputs. Item 36's
   live stages necessarily run under the changed live instructions, so
   each live stage additionally requires a SEPARATELY RECORDED MATCHED
   CONTROL (the same 10 tasks on the then-live config without that stage's
   layer, its own metric record) before the stage can be evaluated; the
   4364f700-era BEFORE alone cannot isolate a live stage effect.
2. **Prepare/execute split.** `--prepare-only` writes `prepared.json`;
   the stage layer is applied to that home; `--execute` runs against it
   without re-preparing or overwriting `config.toml` (prepare-phase flags
   are refused under `--execute`). `--extra-config FILE` exists as
   documented: prepare-phase only, fragment appended and hash-recorded.
   `--arm` is only a label; what was measured is proven by the execute
   snapshot, not the label.
3. **Active-layer verification + rollout selection.** Before the first
   task, execute verifies the pinned base in the prepared home (AGENTS
   exact; every pinned skill file present/unchanged; stage additions
   recorded) and snapshots the whole CODEX_HOME layer (auth and session
   output excluded) into `execute-snapshot.json`; `results.json` records
   the snapshot aggregate, `config.toml`/`hooks.json`/AGENTS hashes,
   whether config changed since prepare, and skill additions vs the pin.
   The stage's ten rollouts are selected ONLY as the `thread.started`
   thread ids recorded per task (frozen order) in `results.json`
   (`rollout_selection`), each resolved to
   `sessions/**/rollout-*<thread_id>.jsonl` under that arm's CODEX_HOME —
   for item 36 live runs, under the live sessions tree filtered to those
   same recorded ids. Never select by date window alone. Duplicate or
   missing thread ids are named in `rollout_selection` and feed the
   sample rule below.
4. **Scratch guard + checker.** Every resolved write destination is
   validated outside the live `~/.codex` tree before any create/remove
   (a scratch root under live is refused). `check.py` runs with the
   scratch HOME/CODEX_HOME and `python3 -E -B`, so a parent
   `PYTHONOPTIMIZE=1` cannot disable its asserts (regression-tested: a
   pristine fixture still fails under an optimizing parent).

## Amendment 3 (2026-12-03, review codex-20261127-182803-4139 turn 2, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin or count
changed, and no model arm reran. The decision record's margin text is
untouched by this amendment.

1. **Effective instructions.** A global `AGENTS.override.md` takes
   precedence over `AGENTS.md` in Codex, so a pin-verified execute
   REFUSES when one is present in the prepared home (even empty);
   hashing `AGENTS.md` alone no longer claims the pinned instructions
   were measured. `results.json` records the override's hash when a
   `--no-pin` diagnostic snapshots one.
2. **Execute inherits prepared settings.** `--execute` takes arm,
   model and effort from `prepared.json`; a CLI value that disagrees
   refuses before the first task, as do prepared settings that
   disagree with the pin's model/effort. Skill provenance in
   `results.json` comes from the manifest, not execute-phase flags.
3. **Retries keep every attempt.** Each execute writes
   `attempts/attempt-NNN.json`; `results.json` is the FINAL
   task-to-rollout manifest selecting the latest attempt per frozen
   task (superseded attempts retained and listed). The unchanged
   frozen probe measures exactly that selection via the generated
   `probe-home/` (`HOME=<probe-home>`, its sessions tree links only
   the selected rollouts; the exact command is recorded in
   `results.json`), never a bare date-window scan over all attempts.
4. **File-level write guard.** Prepare requires a fresh scratch
   destination. Every runner output file is written without following
   an existing destination symlink (the link is replaced, its target
   untouched), so a reused prepared home cannot redirect a write
   into live `~/.codex` even when its parent directories are clean.

## Amendment 4 (2026-12-03, review codex-20261127-182803-4139 turn 4, before any AFTER arm)

Runner mechanics only, superseding Amendment 3 §3's "latest attempt per
frozen task" selection wording: no frozen prompt, fixture, task, margin,
sample rule or count changed, and no model arm reran.

1. **Attempt config fingerprint.** Each attempt records a pin+layer
   fingerprint (pin_verified; the effective stage inputs from the
   execute snapshot — config, AGENTS(+override), hooks, skills and
   agents trees — and arm/model/effort; mutable runtime state Codex
   writes into CODEX_HOME during tasks does not move it) in its
   attempt file, and
   every row it produces is stamped with it. Combining a retry row with
   retained binding observations under a different fingerprint (or with
   legacy unfingerprinted rows) REFUSES — pre-launch when the mismatch
   is already provable, and again at merge — so a retry never relabels
   earlier observations with its own pin/layer configuration. If no new
   row enters the cohort, `results.json` keeps describing the binding
   attempt's configuration.
2. **Binding-cohort replacement.** A retry replaces only tasks
   previously missing, unknown or ineligible (no known check result, no
   thread/rollout identity, or a task/thread/file mapping that no
   longer validates, §3 below). A new row for a binding task — pass or
   fail — is rejected from the selection and listed in
   `rejected_retry_rows` (its attempt file is retained), so a full
   retry cannot erase a known failure or otherwise move the verdict.
3. **Rollout accounting.** Task, thread and file are validated together
   before `probe-home/` is touched: the rollout file must exist, its
   basename must name the recorded thread, and thread id, real path
   and basename must be unique across tasks. The new probe-home is
   built in a staging sibling from exactly the valid mappings and
   swapped in, and `rollout_selection` reports the valid count, every
   affected task id by failure kind, and `sample_status`
   (`complete` only when all ten mappings validate, else
   `insufficient-sample`, mirrored in `insufficient_sample_tasks`), so
   manifest and probe-home always agree.

## Amendment 5 (2026-12-03, review codex-20261127-182803-4139 turn 5, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed, and no model arm reran. The
live-revert comparator question (Amendment 2 §1's matched control
vs the margin section's BEFORE comparison) remains OPEN for the
owner/Analyst and is untouched by this amendment.

1. **Probe eligibility is joined at the runner.** Each rollout is
   decoded by the unchanged frozen probe when the row is created,
   when a prior cohort is loaded, and again at merge/selection;
   the row records `probe_decode_status` and `probe_status`
   (`eligible`/`ineligible`/`unknown`/`missing`). A prompt-only
   rollout is therefore ineligible from birth: not binding,
   replaceable by a retry, and never counted toward a complete
   sample. `rollout_selection` keeps the two axes separate:
   file-mapping validity (`valid_rollout_*`, `mapping_status`)
   and probe eligibility (`probe_eligible_*`,
   `probe_ineligible_tasks`, `tasks_without_eligible_rollout`);
   `sample_status` is `complete` only when every frozen task is
   both validly mapped and probe-eligible.
2. **Rollout ownership.** Task/thread/file validation also reads
   the identity recorded inside the rollout file (session-meta
   session id, workspace cwd, user prompt). A file whose recorded
   workspace or prompt belongs to a different frozen task does
   not certify the task it is assigned to — including after a
   duplicate collision is removed by replacing only the sibling —
   and stays replaceable until that task itself gets a rollout
   whose recorded identity matches (or records none).
3. **Legacy fingerprints stay absent.** When a retry selects no
   new row, `results.json` retains the prior cohort's pin,
   active-layer and fingerprint values — including their absence
   on legacy manifests — so a rejected retry cannot stamp its
   fingerprint onto unfingerprinted rows, and a later retry next
   to those rows still refuses for want of a verifiable
   configuration (fresh cohort required).
4. **Hook scripts are fingerprinted by content.** The execute
   snapshot records the content digest of every absolute-path
   executable referenced by the active `hooks.json` command(s),
   and those digests feed the attempt fingerprint; editing the
   SessionStart script at an unchanged installed path therefore
   changes the fingerprint even when `hooks.json` is
   byte-identical.
5. **One publication point.** Each selection's probe view is an
   immutable `probe-homes/<selection-digest>/` tree (digest over
   the ordered valid ids, paths and file contents); staging it
   touches no published view. `results.json` publishes that
   immutable path through its own atomic replacement, and the
   `probe-home` convenience link swings only after that write
   succeeds, so an interrupted or failed manifest write leaves
   the last published manifest measuring its own cohort.

## Amendment 6 (2026-12-03, review codex-20261127-182803-4139 turn 6, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed, and no model arm reran. The
live-revert comparator question remains OPEN for the
owner/Analyst and is untouched by this amendment.

1. **Authored prompts must be the frozen prompt.** Ownership now
   requires any authored prompt recorded in a rollout (harness
   wrappers stripped) to carry the assigned task's frozen prompt;
   an unrelated diagnostic that prompts its own `think` call in a
   same-named workspace no longer certifies a task. When the row
   records its launch repo, the rollout's recorded cwd must be
   that repo and the file must live under that arm's sessions
   tree. A rollout recording no authored prompt stays neutral on
   the prompt axis, as before.
2. **Bad retries cannot unbind a failure.** An incoming retry row
   claiming a retained binding row's thread or rollout file is
   rejected before merging; the retained observation stays and
   the incoming task stays replaceable. A binding owner that is
   invalid only through such a duplicate claim — including in an
   already-published cohort — is likewise not replaceable; only
   the claimant is.
3. **Primary-root eligibility.** Runner eligibility is the frozen
   probe's primary-root eligibility: a probe-eligible subagent
   thread is reported separately (`probe_subagent_tasks`,
   `probe_status`/`subagent`), is not binding, does not count
   toward `probe_eligible_count`, and its task stays replaceable.
4. **Published probe views hold copies.** Each immutable
   `probe-homes/<selection-digest>/` tree now contains independent
   copies of the selected rollout bytes, with the digest derived
   from those copies, so appending to or removing a source
   rollout cannot change metrics reproduced from a published
   manifest. A pre-Amendment-6 symlink view of the same selection
   is materialized into copies at the same digest path.
5. **Attempt ids survive publication failure.** Attempt numbers
   are allocated from the on-disk attempt records as well as the
   last published manifest, each `attempts/attempt-NNN.json` is
   created exclusively and never overwritten, and an attempt
   whose `results.json` publication failed rejoins the next
   manifest's attempt history from its retained record.

## Amendment 7 (2026-12-03, review codex-20261127-182803-4139 turn 7, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed, and no model arm reran. The
live-revert comparator question remains OPEN for the
owner/Analyst and is untouched by this amendment.

1. **Competing retry rows are resolved together.** When incoming
   rows in one retry claim the same thread or rollout file,
   ownership is validated for the contenders before any claim is
   assigned: the uniquely verified owner is retained in either
   row order, and when ownership is ambiguous every contender is
   rejected and those tasks stay insufficient. An earlier invalid
   row can no longer displace the genuine owner of a failure.
2. **Unpublished attempts rejoin the binding cohort.** Before a
   retry launches, completed attempts numbered after the last
   published manifest — exactly those whose `results.json` write
   failed — are recovered from their exclusive attempt records
   in order, through the same probe-eligibility, replaceability,
   ownership and config-fingerprint checks as a published merge.
   A record whose task rows cannot be reconstructed refuses
   before any verdict is published, so a failed manifest write
   can no longer remove a known failure from the cohort.
3. **Ownership requires the frozen prompt and the arm
   boundary.** Any authored prompt recorded in a rollout,
   harness wrappers stripped, must be exactly the assigned
   task's frozen prompt — an appended directive or additional
   user instruction means different instructions were measured.
   Sessions-tree containment applies whenever the launch repo is
   recorded, independently of whether the rollout records a cwd.
4. **The manifest derives from its staged probe view.** The
   immutable copies are staged once and the published
   `rollout_selection` (valid mappings, probe eligibility,
   counts, sample status) is derived from those staged copies,
   so a manifest cannot declare more eligible roots than the
   probe view it names contains. A legacy pre-copies view at an
   already-published digest path is never renamed away: the
   copied format is published under a new versioned path and
   the next manifest switches to it atomically, keeping the old
   path available to its readers (superseding Amendment 6 §4's
   same-path materialization wording).
5. **Probe staging checks its destination first.** The resolved
   `probe-homes` parent (and each staging destination) is
   validated outside the live `~/.codex` tree before any
   directory is created or removed.

## Amendment 8 (2026-12-03, review codex-20261127-182803-4139 turn 8, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed, and no model arm reran. The
live-revert comparator question remains OPEN for the
owner/Analyst and is untouched by this amendment.

1. **Recovery re-verifies provenance; the manifest must
   describe its rows.** A recovered attempt record must carry
   exactly one row per declared task id (missing, duplicate or
   unexpected rows refuse before any retry launches), and
   per-row pin/fingerprint stamps must agree with the record's
   own claims. Recovery returns the cohort's pin + fingerprint
   provenance with its rows, and before publication the
   manifest's pin/fingerprint are verified against every
   selected binding observation — including when no earlier
   `results.json` exists — so an unpinned cohort can no longer
   be certified as pin-verified by a later pinned retry whose
   rows were all rejected.
2. **Invalid contenders are removed before collisions are
   resolved.** When incoming rows claim the same thread or
   rollout file, individually invalid rows are rejected first
   and the remaining verified rows are re-clustered on the
   claims they share with each other; a malformed bridge row
   can no longer connect two independently verified failures
   into one ambiguous cluster and erase both.
3. **Manifest and frozen scanner count the same roots.**
   Rollout discovery and validation accept only names the
   frozen scanner reads (`.jsonl`, `.jsonl.zst`). On the
   manifest path the staged copies are validated once more
   before the view digest is taken and copies failing that
   final staged validation are excluded from the view, so
   eligibility in the manifest is computed from the same
   staged copies that get published; the eligible primary
   roots the scanner finds in the view are then verified
   against the selection before publication.
4. **Compressed rollouts get the same ownership checks.**
   Ownership reads rollouts through the frozen probe's own
   line reader — the reader eligibility uses — so a
   `.jsonl.zst` rollout's recorded prompt and workspace are
   checked exactly as plain JSONL; compression alone no
   longer makes a rollout ownership-neutral.

## Amendment 9 (2026-12-03, review codex-20261203-045432-b7f6 turn 2, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed, and no model arm reran. The
live-revert comparator question remains OPEN for the
owner/Analyst and is untouched by this amendment.

1. **Published copies are authoritative on every retry.** A
   previously published row is rebound to its immutable
   published copy whenever that copy exists — not only when
   the source file is gone — so a source changed after
   publication (a session continued with a later user
   message) can no longer make a known failure replaceable.
   The original path stays recorded as provenance.
2. **Final staged rows are re-verified before publication.**
   Staging re-derives eligibility from the staged copies, so
   the manifest's pin/fingerprint are verified against the
   final staged binding rows — inside the staging step and
   again immediately before `results.json` is written. A row
   that was ineligible at merge time (hence unverified then)
   cannot become binding at staging under a pin claim it was
   not measured under.
3. **Trust derives from the locked scratch.** Allowed
   sessions/view roots are derived from the locked scratch
   root; stored manifest paths (`probe_home`,
   `prepared.json` home/CODEX_HOME, published-copy paths)
   are validated against those roots before use, and a
   published copy is trusted only for its recorded task
   mapping. A copied or restored manifest can no longer
   import another arm's home or rollouts.
4. **Discovery covers both session trees.** Thread rollout
   discovery collects candidates from `sessions` and
   `archived_sessions` — the trees the frozen scanner reads —
   before the decoded-content ambiguity check, so moving a
   rollout between them neither hides a divergent copy nor
   makes a completed task appear missing.
5. **Refused prepare writes nothing.** Prepare inputs are
   validated read-only before the scratch lock (and its
   directory) is created; the lock is then held exclusively
   through preparation and publication, where the inputs are
   re-verified. This restores Amendment 2 §1's "verifies
   BEFORE writing anything" for the CLI path, lock included.
6. **Drift attribution corrected (documentation only).** The
   post-window scan-wide drift explanation now names Muse's
   own scanner (`scan_muse`: every `session.jsonl`, no
   prefilter) for the 117-session evening-gate observation,
   in the Frozen-probe section above and in `../README.md`;
   the mtime prefilter described there is Claude's
   (`scan_claude`). No count changed.

## Amendment 10 (2026-12-06, item 58, after gate #57 PASS, before any AFTER arm)

Runner mechanics only: no frozen prompt, fixture, task, margin,
verdict, sample rule or count changed. The live-revert comparator
question remains OPEN for the owner/Analyst (gate 66) and is
untouched by this amendment. The retired Python runner and its test
suite are deleted after the Rust runner passed pre-flight gate `#57`
(`plan/braind-hooks:01M95HTJYR4HG07CFNTDW9Q9FD`, 10/10 pass,
`T=0 L=0 Z=10`, `arm_status=ok`, `sample_status=complete`).

1. **Rust runner.** The runner is
   `cargo run -p brain-evals --bin codex-matched`
   (`prepare` / `execute` / `observe` / `report`); its normative
   contracts are runner parts 1–5 in `plan/braind-hooks`. The frozen
   probe (`../probe.py`, `../test_probe.py`, `../METHOD.md`,
   `../agy_v1_roster.json`), frozen tasks (`tasks/`,
   `tasks-manifest.json`), `pinned-before-inputs.json`, and
   `RESULTS-before.md` remain unchanged.
2. **Single-shot arms.** `execute` validates all inputs read-only,
   then claims the scratch atomically and persistently before
   launching any child. A failed or interrupted arm is rerun into a
   fresh scratch; arm resume/repair machinery is retired.
3. **Wrapper-aware ownership and golden check.** Rollout ownership
   strips verified `AGENTS` and environment wrappers (A7.3). The
   golden check (`golden-ownership`) maps the ten parked BEFORE
   rollouts 10/10.
4. **System-skills read-only freeze (`6cfa24db`).** `prepare` freezes
   `skills/.system/` read-only so host `codex-cli 0.174.0` preserves
   parity with the parked `0.171.0` BEFORE inputs and cannot
   auto-upgrade system skills mid-arm (verified in gate `#57`,
   `plan/braind-hooks:01M95HTJYR4HG07CFNTDW9Q9FD`).
5. **Superseded provisions.** This amendment SUPERSEDES the
   in-place retry, cohort-merge, published-copy, and recovery
   provisions of Amendments 3–9:
   - A3.3 (*Retries keep every attempt*),
   - A4.2 (*Binding-cohort replacement*),
   - A5.3 (*Legacy fingerprints stay absent*),
   - A5.5 (*One publication point*),
   - A6.2 (*Bad retries cannot unbind a failure*),
   - A6.4 (*Published probe views hold copies*),
   - A6.5 (*Attempt ids survive publication failure*),
   - A7.1 (*Competing retry rows are resolved together*),
   - A7.2 (*Unpublished attempts rejoin the binding cohort*),
   - A7.5 (*Probe staging checks its destination first*),
   - A8.1 (*Recovery re-verifies provenance; the manifest must describe its rows*),
   - A8.2 (*Invalid contenders are removed before collisions are resolved*),
   - A9.1 (*Published copies are authoritative on every retry*),
   - A9.2 (*Final staged rows are re-verified before publication*),
   - A9.3 (*Trust derives from the locked scratch*).
6. **Stricter A8.4.** A8.4 (*Compressed rollouts get the same
   ownership checks*) is satisfied more strictly: a `.zst` rollout
   leaves its task unmapped rather than decoding compressed
   rollouts.
7. **Carried-forward provisions.** Every other provision carries
   forward unchanged, notably: A1 (sandbox settings
   `danger-full-access` and `approval_policy=never`); A2.1–A2.4
   (pinned BEFORE inputs, prepare/execute split, active-layer
   verification and thread-id rollout selection, scratch guard and
   `python3 -E -B` checker); A3.1 (*Effective instructions*), A3.2
   (*Execute inherits prepared settings*), A3.4 (*File-level write
   guard*); A4.1 (*Attempt config fingerprint*), A4.3 (*Rollout
   accounting*); A5.1 (*Probe eligibility is joined at the runner*),
   A5.2 (*Rollout ownership*), A5.4 (*Hook scripts are fingerprinted
   by content*); A6.1 (*Authored prompts must be the frozen
   prompt*), A6.3 (*Primary-root eligibility*); A7.3 (*Ownership
   requires the frozen prompt and the arm boundary*), A7.4 (*The
   manifest derives from its staged probe view*); A8.3 (*Manifest
   and frozen scanner count the same roots*); A9.4 (*Discovery
   covers both session trees*), A9.5 (*Refused prepare writes
   nothing*); the plugin-root freeze before T01; and the
   braind-only hook-stage identity.
8. **Accepted residuals.** Accepted residuals under the single-shot
   Rust runner are recorded in charter triage record
   `plan/braind-hooks:01M8ZTE9KYC0Z7QJ8RD467FB4N`.

## Metrics (per arm)

Repo probe over the arm's selected rollouts (`HOME=<scratch
probe-home>` per Amendment 3 §3, `--harness codex`, window covering
the run dates): eligible / decoded /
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

Sample rule (unambiguous, Amendment 2; the decision record says the
same). Let eligible = tasks with a decoded, eligible rollout in the AFTER
arm; the other tasks are missing/unknown/ineligible and are named by id.
Verdicts, in precedence order:

1. **REVERT** — evaluated first, on known data only. The pp rules use the
   eligible tasks as denominator (named in the metric record). The
   task-success rule is PAIRED: it counts only tasks whose check result
   is known in BOTH arms; missing/unknown tasks neither count as drops
   nor dilute the count. Two known paired drops revert the stage even
   when the sample is also insufficient (e.g. 9 eligible, 1 unknown, 2
   paired drops → REVERT, not insufficient-sample).
2. **INSUFFICIENT-SAMPLE** — if no revert rule trips but eligible < 10
   (any missing/unknown/ineligible task, including the 8/10 and 9/10
   cases): the stage neither passes nor advances; the next stage is
   blocked until the named tasks are rerun into eligibility or the stage
   is abandoned. Denominators below 8 eligible additionally bar even a
   provisional pp reading.
3. **PASS ("did not regress")** — only at 10/10 eligible with no revert
   rule tripped.

With n=10, 10pp is one task: every borderline verdict must name the
task(s) that flipped. No metric implies a stage *helps*
thinking/learning; this protocol only licenses "did not regress" claims.

## BEFORE arm

Run 2026-11-27 (this item) in scratch under
`/tmp/codex-before-item21`; per-task results in `RESULTS-before.md` in this
directory and the metric record learned into `plan/braind-hooks`. No live
`~/.codex` file was written.
