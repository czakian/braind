# M12 evidence note — Public eval suite & token-audit publication

Milestone: M12 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11. Machine: x86_64 Linux, i9-14900KF, 32 cores.

## Implemented (publication + one eval suite; no runtime code)

- Public suite `suites::public` in `crates/brain-evals/src/suites.rs`
  over frozen `crates/brain-evals/fixtures/public/cases.jsonl`
  (13 cases, SHA-256
  `d43915497aa7fc9d49a4850ea6f41d84387a1c00fa43e5e588d2fb492a3f7cce`):
  LongMemEval-ability-mapped (extraction 3, multi_session 2,
  knowledge_update 3, temporal 2, abstention 3), driven through the
  real daemon, gated at 1.0 in `crates/brain-evals/src/main.rs`
  (`public` added to `Output`, printed, and gated with the other
  deterministic suites). Each case records M1-accounted payload
  tokens (envelope `cost` sum of its answering think pages),
  conflict status, and turn distance (intervening records, by
  construction). Separation groups (by ability / conflict /
  turn-distance bucket) computed by pure `grouped`/`separation`
  helpers; answer-case Recall@5/@10, MRR, binary nDCG@10;
  abstention/temporal groups report NaN (null in JSON) retrieval
  metrics rather than a fabricated rank.
- Unit tests: `suites::public_tests` (separation metrics, NaN group,
  distance buckets, empty input).
- Publication: `evals/PUBLISHED.md` (all five artifacts: public
  suite accuracy + tokens-per-answer, M9 suite results, retrieval
  separation by conflict status and turn distance, fresh tools/list
  audit, and per-number command/fixture/model/machine/caveats);
  `evals/results/public-m12.json` checked in (gitignore exceptions
  added in `evals/.gitignore` for it and this note).

## Dataset decision (deviation, recorded not hidden)

No LoCoMo/LongMemEval-S subset is published: neither dataset is
vendored here and redistributing items needs its own licence review.
The public fixture is braind-authored synthetic data (workspace
licence MIT OR Apache-2.0) mapped to LongMemEval's five abilities.
`evals/PUBLISHED.md` states this first and forbids citing it as a
LongMemEval score. The literal "LoCoMo or LongMemEval-S subset"
acceptance item is therefore **not met as written**; see
Unresolved in the milestone return.

## Measured (hash deterministic floor)

`cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916` (exit 0):
public accuracy 1.000 (13/13), mean payload 354.0 accounted tokens;
temporal knowledge_update/abstention/temporal 1.000/1.000/1.000;
seed nDCG@10 0.7655 ≥ 0.746, navigated 1.000, routed 0.9167 ≥ 0.916;
lifecycle 1.000, portability 1.000. Separation: current (5 cases)
acc/R@5 1.000/1.000 payload 348.0; shadowed (6) 1.000/1.000 (answer
cases) payload 442.7; tombstoned (2) acc 1.000, retrieval null,
payload 103.0; turn distance 0/1-2/3+ acc 1.000 each, payload
141.6/434.8/538.8.

Fresh schema audit (`token-audit schema`): total 9441 primary
(bge-m3 XLM-R @5617a9f) / 5151 secondary (GPT-2) vs M0 12335/7648
(−23.5%/−32.6%). Tokens-per-answer = 5151/N + 354.0: N=1 5505.0,
N=10 869.1, N=20 611.5, N=100 405.5 (formula published; N=20 is
illustrative, not measured).

## Acceptance disposition

Four of five artifacts are published and reproduced by the gate run
above; the external-dataset item is substituted as recorded above,
so M12 does **not** land as fully accepted. Independent
clean-checkout reproduction: the gate commands were re-run in this
checkout (see milestone return); a truly clean checkout cannot
exist for uncommitted work, and the Gemini external review is the
second-agent check. Candle arm for the public suite: not run —
the suite's claims are deterministic-behaviour claims on the hash
floor, and PUBLISHED.md says so.

## Gemini review disposition (gemini-20261211-170513-98a1, needs_changes)

Confirmed and fixed: (high) separation() dropped missed answer
cases from metric denominators — PublicResult now carries explicit
`rankable` + per-case metrics over all required markers (miss = 0),
with tests for misses, all-miss (0 not NaN), ranks 6/11, and
two-marker multi-session metrics; (high) PUBLISHED candle claim
corrected to M0/M7 only; (medium) gitignore exceptions added for
referenced M1/M2/M3/M5 evidence + M2/M3 baselines; (medium)
multi-session metrics now use both markers and both must rank
top-5; (medium) temporal cases assert the billed current-time page
(no old-text leak), as_of echo, and top-5 stale rank, intervening
records now precede the update so the as-of instant sees them, and
answer cases assert no false-positive abstention; knowledge-update
queries now use the shared subject so versions compete; (low)
per-tool sum wording, tokenizer revisions/SHAs, hash ModelId,
public-m12.json assembly description + stripped local paths,
clippy pre-existing-warnings note, and the empty-page payload
undercount are all corrected/recorded in PUBLISHED.md.
Confirmed, not fixable in M12 scope: the external
LoCoMo/LongMemEval-S item remains substituted and blocks full
acceptance (recorded above); a fresh clean-checkout reproduction
requires the whole uncommitted milestone stack to be committed
first, which this session is instructed not to do.
Re-check requested via review reply after these fixes.
