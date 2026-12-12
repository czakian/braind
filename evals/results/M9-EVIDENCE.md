# M9 evidence note — Derived temporal validity & point-in-time queries

Milestone: M9 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Pre-registered acceptance: knowledge-update and abstention at 1.0 on the
frozen fixture (deterministic behaviours); temporal graded by the
fixture's judgements. No persisted format change: intervals are derived
from the existing append-only `records` table (rev + `created_at` +
tombstone), so a pre-M9 brain opens post-M9 with identical default
answers and there is nothing to migrate or downgrade.

## Implemented

- Pure derivation `brain_core::validity::{derive_validity, version_at,
  chain_tombstoned}` (`crates/brain-core/src/validity.rs`): sorts by
  (rev, created_at, version_id), intervals `[valid_from, valid_to)`,
  next version's start closes the previous, tombstone gets an empty
  `[t, t)` interval terminating the chain. Property tests: never
  overlap, current open-ended iff not tombstoned, `[from, to)`
  boundaries, idempotent and order-independent, same-timestamp
  highest-rev wins, empty chain.
- Store read paths (no writes): `Knowledge::entity_versions` and
  `Knowledge::scan_records` over the authoritative records table.
- Point-in-time: `think` search gains `as_of` (RFC3339, daemon tool
  `crates/braind/src/tools/think.rs`); `brain_search::ThinkArgs::as_of`.
  The version valid at that instant is embedded on the fly (shadowed
  versions have no chunk rows) and ranked by cosine; its envelope is
  labelled `stale: true` when it is not the current version and the
  response carries `as_of`. Default (no `as_of`) pages omit both new
  fields — byte-identical shape, pinned by contract tests in
  `envelope.rs`/`think.rs` (not by the suites).
  Malformed `as_of` refuses loudly; `as_of`+`where` and `as_of`+`ref`
  refuse; as-of before any record existed returns an empty page.
- Chain follow: `versions[]` now carries `valid_from`, `valid_to`,
  `tombstone`, `current`, plus top-level `tombstoned` (existing
  version_id/rev fields unchanged).
- Abstention (flag-gated, §3.5): `BRAIND_ABSTENTION=on` enables
  `detect_abstention` — distinctive-token majority coverage (>0.5 of
  deduplicated query tokens) over non-current versions, scoped to the
  caller's filtered/windowed space and suppressed when any live
  current record covers the query. Typed `abstention { reason, refs }` on the
  response (`shadowed_only` | `tombstoned_only` |
  `shadowed_and_tombstoned`); stale text is never surfaced as current.
  Flag off: field absent entirely.

## Memory-behaviour suite (deliverable, frozen)

`crates/brain-evals/fixtures/temporal/cases.jsonl` (2 knowledge-update,
4 abstention, 2 temporal cases, LongMemEval-mapped) driven through the
real daemon in `crates/brain-evals/src/suites.rs::temporal`, wired into
`brain-evals` output and gated at 1.0 in `main.rs`.

Measured (2026-12-11, this checkout, HashEmbedder fixture path):
`cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0
--route-gate 0.916` → knowledge_update 1.000, abstention 1.000,
temporal 1.000 (8/8 cases incl. shadowed_only and a live-answer
negative control, each with 2 distractor records); nDCG@10 0.7655 ≥
0.746, navigated 1.000, routed 0.9167 ≥ 0.916 — existing floors
unmoved. Default-response shape is pinned by the envelope/think
contract tests (new keys omitted when unset), not by the suites.
Schema delta (token-audit `schema`, re-run after the golden regen):
total 9441 primary / 5151 secondary vs checked-in M2 9342/5091 —
think +99/+60, entirely the one new optional `as_of` field (vs the
fresh post-M2 audit 9395/5122 the delta is +46/+29).

Unit/integration tests: `brain-core` validity properties (4 tests),
`brain-search` `as_of_returns_version_valid_then_labelled_stale`,
`abstention_signals_shadowed_and_tombstoned_only` (incl. flag-off and
stopword-only negatives), envelope M9 contract test; tools/list golden
regenerated deliberately for the one new `think.as_of` field.

## Gemini review disposition (gemini-20261211-150005-86af, needs_changes)

Confirmed and fixed: abstention now requires distinctive-token
majority coverage, is scoped to the caller's kind/topics/tags/
confidence/window space, never runs under `where`, and is suppressed
when any live current record covers the query; `historical_think`
refuses windowed brains loudly, computes focus, excludes view
descriptors, follows stale hits via their record (record/evidence/
chain), and excerpts/embeds only the first chunk through
`embed_text_current`; `derive_validity` clamps effective starts
monotonic under clock step-back (seeded randomized property test);
chain uses `shadow.entity_id` (alias-safe); the grpc corpus parity
test strips the new interval instants and passes
(`cargo test -p braind --features grpc --test corpus
cli_corpus_import_and_update_without_mcp_match_http_identically`);
suite gained distractors, shadowed_only + negative-control cases, an
RAII env guard, distinct temporal arm, and daemon-level malformed
`as_of` / `as_of`+`ref` refusal checks; store unit tests for
`entity_versions`/`scan_records`; schema description no longer leaks
the milestone tag. Not measured: abstention/as-of latency at scale
(history scan is O(versions) per call while the flag is on; recorded
here, not gated, as both paths are opt-in).

## Acceptance disposition

Suite acceptance met at 1.0/1.0/1.0 as above. Rollback: `as_of` and
`BRAIND_ABSTENTION` are additive/opt-in; removing them restores prior
behaviour exactly. Edge-level (fact-triple) validity remains out of
scope per §4 M9 — record-level intervals sufficed for the suite.
