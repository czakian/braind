# M11 Evidence — Markdown round-trip & optional local extraction (COMPLETE: library core + eval suite + CLI adoption surface)

Spec: docs/IMPROVEMENT-MILESTONES.md §4 M11; ledger plan/braind_impromevents_12072026 item 12.
Scope implemented as a pure portability core plus a daemon-level eval suite; no new MCP verb, no storage side door.

## Stage 3 — daemon-facing adoption surface (this update)

Surface chosen: **`braind markdown export|import|extract` CLI**, not a new MCP verb.
Why: a 13th wire verb would pay the M2 schema tax in every session, require a new
gRPC RPC + proto change, and churn the tools-list golden; the CLI follows existing
patterns — `corpus import` (daemon client over `corpus::Caller`: McpClient /
GrpcCaller / InProcess) for import, `reembed --dry-run`/`index` (standalone read,
no daemon lock, no models) for export. No existing verb can enumerate a brain's
records (think search is ranked/capped; query is SQL over the exact plane), so
export reads the partition directly like the dry-run path. Extraction is purely
local file work and never needed the daemon.

- `crates/braind/src/markdown.rs`: `export_at` (standalone partition read;
  mid-reembed brains refused), `current_records` (max-rev, non-tombstoned →
  MarkdownRecord preserving kind/topics/tags/evidence/confidence/tier/links/
  created_at/query), `export_files` (deterministic `NNN-slug.md`),
  `import_markdown` over `corpus::Caller` (parse → `validate_import` → hash-plan
  via `plan_import_for`; Create→`learn`, Update→`relearn`, Unchanged→skip,
  Conflict→loud refusal naming the ref; cross-brain/ref-less reruns plan against
  the duplicate-title holder the learn refusal names), `extraction_config`
  (off unless `--enable`; any model other than the shipped `local-heuristic`
  is unavailable → loud refusal).
- `crates/braind/src/main.rs`: `markdown export --brain [--topic] [--since] --out`,
  `markdown import <path>... --brain [--create] [--strict] [--transport/--remote]`
  (same transport resolution as corpus), `markdown extract <path> [--enable]
  [--model] [--revision]` (prints candidates JSON, `persisted: 0`).
- Daemon/integration test: `crates/braind/tests/markdown.rs` wires the frozen
  portability fixture through the NEW surface (export shape + InProcess import):
  round-trip think equivalence, topic subset, rerun Unchanged, edit→Update
  (chain rev 2), stale-export conflict naming the ref with no write, tombstone
  conflict, strict refusal, dangling-evidence re-resolution refusal, standalone
  `export_at` on a stopped brain, and binary CLI extract off/unavailable/on.
  3 passed. The eval `suites::portability` suite is unchanged and still green
  (see gate run below).
- No MCP verb added → tools-list golden/snapshot untouched.
- Learned-LLM extraction remains out of scope: the `Extractor` trait seam +
  `ExtractionConfig` (model+revision recorded) is where a future local model
  swaps in; `braind markdown extract --model <other>` refuses as unavailable
  until one exists.

## Design

- `crates/brain-core/src/markdown.rs`: `MarkdownRecord` + `export_markdown`/`parse_markdown`
  (frontmatter as single-line JSON scalars/arrays — a YAML subset, no new dependency;
  `braind_ref` + `braind_hash` = SHA-256 of canonical content), `filter_subset` (topic-prefix subset export),
  `plan_import` (Create / Update / Unchanged / Conflict naming the ref; changed-since-export
  refuses, never last-write-wins; no current target in destination = Create, so fresh/cross-brain
  import gets new entity ids), `validate_import` (delegates to `standards::check` — identical to direct learn).
- Import execution goes through the normal daemon `learn`/`relearn` verbs (standards, evidence
  re-resolution and chunking apply). Pointer-like text in a body is inert: only frontmatter
  `evidence` is evidence, and `record` entries must parse as pointers and re-resolve at write.
- Extraction: `extract_candidates` with `ExtractionConfig` (off by default; `available=false`
  = local model cannot load → `ModelUnavailable` loud refusal, never empty success).
  Deterministic local heuristic (model `local-heuristic` revision `v1`, recorded on every
  candidate): one candidate per `- ` bullet under a heading, kind fact, no evidence,
  `needs_evidence=true`. It persists nothing; an explicit `learn` is required.

## Acceptance (pre-registered)

- Round-trip fixture green at 1.0 (deterministic behaviour, same bar as M9 suites).
- Extraction precision/recall floors pre-registered in
  `crates/brain-evals/fixtures/portability/expected.json`: precision >= 0.80, recall >= 0.75
  (precision matters more, per spec).

## Measured (this checkout, 2026-12-11)

Command: `cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916`

- portability 1.000 (rt1/rt2/rt3, edit_updates_one, conflict_refused, tombstone_conflict, standards_flagged, extraction_golden all true)
- extraction precision 0.800 (4/5 candidates; the one false positive is the seeded noise bullet), recall 1.000 (4/4)
- nDCG@10 0.7655 >= 0.746, navigated 1.000, routed 0.9167 >= 0.916, knowledge_update/abstention/temporal/lifecycle all 1.000

Unit tests: `cargo test -p brain-core markdown::tests` — 7 passed (round-trip/hash stability,
edit/conflict, malformed refusal, standards/forgery, extraction off/unavailable/proposes-only,
whitespace/segment/unknown-kind/missing-hash strictness, unique titles/fences/learn-args).

Gemini review gemini-20261211-162901-2f3c (needs_changes) findings disposition:
confirmed and fixed — missing-hash last-write-wins bypass, unknown/duplicate frontmatter keys,
leading-whitespace round-trip corruption, non-segment topic matching, unknown-kind coercion in
validate_import, duplicate extraction titles, fenced-code extraction, candidate learn-shape
(Serialize + to_learn_args + Extractor trait), tombstone resurrection in the suite's
current_markdown, serialized-text edit with untouched-chain==1 assertions, daemon strict/dangling
negatives, fmt failure, unquoted-scalar parsing. Fidelity fields (confidence/tier/links/created_at/
query) and window subsetting added. Not addressed: a `braind markdown` CLI/MCP verb — rejected as
scope for this milestone (spec acceptance is the round-trip fixture through learn/relearn; a new
MCP verb would change the tools-list snapshot, a new CLI needs the corpus Caller transport);
recorded here as the remaining adoption-surface gap, not claimed as shipped.

## Gate set (§3.1)

- `cargo fmt --all --check`: OK (M11 files formatted; no other files touched).
- `cargo clippy --workspace --all-targets`: exits 0 with pre-existing warnings in non-M11 files
  (brain-embed/brain-search must_use/type_complexity, braind unused, daemon cloned_ref_to_slice_refs);
  zero warnings in M11 files. §3.1 clippy-clean not met on this checkout (pre-existing, outside M11 scope).
- `cargo test --workspace`: see session note — in-session run fails solely the known
  muse-ancestor hook_stop test, as in M0–M10.

## Out of scope / not done

- Two-way live editor sync, cloud extraction APIs, auto-learning: excluded by spec, not implemented.
- No daemon MCP verb added (Stage 3 decision above): the CLI executes via existing
  learn/relearn/think verbs (additive, no tools-list snapshot change).
- Extraction is a deterministic local heuristic, not a learned local LLM: model+revision are
  recorded as `local-heuristic@v1`; a future LLM extractor swaps behind the `Extractor` trait + `ExtractionConfig`.
- Stage 3 gate note: `cargo test --workspace` in-session shows one hook marker test
  failure only when TMPDIR points inside the repo (the test walks up and finds the
  repo's own marker brain); the detached default-TMPDIR run is the arbiter.
