# M2 evidence note — Schema-tax reduction & progressive disclosure

Milestone: M2 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11. Machine: Linux x86_64.
Baseline: M0 (`evals/results/schema-tokens.json`, M0-EVIDENCE.md §1).

## Commands (second-runner reproduction, from the workspace root)

```bash
cargo run -q -p brain-evals --bin token-audit -- schema --milestone M2 --out evals/results/schema-tokens-m2.json
cargo run -q -p brain-evals --bin token-audit -- schema --milestone M2 --style ref --out schema-tokens-m2-ref.json
cargo test -p braind --test tools_list_snapshot
cargo test -p braind --lib tools::
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
```

Tokenizers (unchanged from M0): primary BAAI/bge-m3 XLM-R @
5617a9f6…, secondary openai-community/gpt2 BPE @ main; content tokens
only. M0 directs M2 to budget against the LLM-side count (secondary):
the embedder's tokenizer is not the consumer's.

## 1. What shipped

1. **Description diet (the load-bearing step).** All 12 tool
   descriptions and every shipped field description (tool-arg structs
   in `crates/braind/src/tools/`, plus `Evidence`/`ViewQuery` in
   brain-core and `RowQuery`/`FilterOp`/`FieldSpec` in brain-store)
   were shortened to disambiguating text: closed vocabularies
   (`kind`, `op`, view names, filter ops), numeric bounds, and refusal
   semantics kept; long-form guidance moved to non-shipped `//`
   comments beside each field and to DESIGN-v1 §8. Shipped
   description text: 17,518 → 6,823 chars (−61%). No field,
   vocabulary, default, or validation shape changed — descriptions do
   not participate in serde validation, and the schema-equivalence
   test below proves the shapes identical.
2. **`$ref` rendering behind capability selection.** `SchemaStyle`
   (`crates/braind/src/tools/mod.rs`): `schemas()` serves `Inline` by
   default; `BRAIND_SCHEMA_STYLE=ref` (set per harness, only where the
   client is known to resolve `$ref`) serves hoisted `$defs`/`$ref`.
   Both renderings derive from the same args structs via schemars.
   Measured result: `Ref` is *larger*, not smaller (see §2), so
   `Inline` remains the default — this sub-step ships as an explicit
   opt-in, not a cost reduction, and the default flip §3.5 describes
   is not warranted by the measurement.
3. **Deferred loading: not taken.** The spec conditions it on steps
   1–2 leaving the total above target. Step 1 alone beats the target
   on the governing tokenizer (§2), so no verb moved behind on-demand
   disclosure and no harness (muse, claude, codex, agy) sees any
   behavioural change: every harness still receives all 12 verbs,
   inline-rendered, exactly as at M0 apart from shorter prose.

## 2. Measured totals (real tokenizers, tools/list array)

| rendering | chars | primary (XLM-R) | secondary (GPT-2) |
|---|---|---|---|
| M0 baseline | 31,918 | 12,335 | 7,648 |
| M2 inline (default) | 21,186 | 9,342 (−24.3%) | **5,091 (−33.4%)** |
| M2 ref (opt-in) | 22,588 | 10,125 (−17.9%) | 5,519 (−27.8%) |

Per-tool secondary (M0 → M2 inline): bus 1335→768, learn 1020→619,
attach 855→531, think 991→695, plan 984→737, relearn 966→632, state
691→568, discover 314→177, query 247→149, forget 104→87, delete
87→74, detach 63→63. Full table: `schema-tokens-m2.json` (checked in
beside the M0 baseline, which is untouched).

**Acceptance (pre-registered: ≥30% vs M0, zero capability loss): met**
on the governing LLM-side tokenizer (−33.4% secondary). On the
embedder's XLM-R tokenizer the same bytes score −24.3%: that
tokenizer prices JSON structure higher (M0 spread 0.613) and is not
the schema consumer; both numbers are reported here rather than
averaged. `$ref` at −27.8%/−17.9% confirms hoisting does not pay on
this registry — each named type is used once per tool.

## 3. Tests (Contract, Token audit, Integration, Negative)

- `tools_list_snapshot` golden regenerated deliberately
  (`UPDATE_GOLDEN=1`); membership (12 verbs, in order) still asserted.
- New in `crates/braind/src/tools/mod.rs` tests:
  `schema_style_parses_only_explicit_ref_as_ref` (unknown values fall
  back to inline), `ref_schemas_resolve_to_the_inline_schemas`
  (validation-shape equality after `$ref` resolution — properties,
  required, enums, closed `additionalProperties:false` identical in
  both styles), `all_verbs_dispatch_under_both_schema_styles`
  (attach/learn/think/plan/state/query/bus/discover/forget/detach
  succeed under each served style; unknown verb and unknown field
  still refuse loudly).
- Existing contracts untouched and passing: bus copy still states
  "queued durably" / "pulled by owner-labeled sessions" with no
  push-delivery promise (`bus_verb` p6 test), every description
  > 20 chars (daemon tools/list test), learn `kind` vocabulary and
  think `ref` description shape (registry unit test).
- Audit determinism: two `schema` runs byte-identical (see gate log).

## 4. Gates

| gate | result |
|---|---|
| cargo fmt --all --check | pass |
| cargo clippy --workspace --all-targets | exit 0; zero warnings in M2 files; pre-existing warnings in untouched crates (same classes as M0/M1 notes) |
| cargo test --workspace | 39 result lines, all ok except the pre-existing environmental `braind/tests/hook_stop muse::no_muse_ancestor_is_silent` (fails only under a muse ancestor process; documented identically in M0/M1 evidence; untouched by M2) |
| eval fixtures 0.746/1.0/0.916 | pass: nDCG@10 0.7465, navigated 1.0000, routed 0.9167 (identical to M0/M1) |

**Rollback:** per sub-step — restore the golden + descriptions for
the diet; unset `BRAIND_SCHEMA_STYLE` (or any non-`ref` value) for
the rendering. No persisted state exists to roll back.

## Fresh verification (2026-12-11, this session)

M2 was already implemented in this dirty checkout; verified end-to-end
with no code edits (git status file set identical before/after).
- Token audit deterministic (two runs byte-identical). Fresh totals
  drift only in `think` (+130 chars / +31 GPT-2 tokens vs the checked-in
  M2 file, from post-M2 think changes on this checkout): inline
  9,395 primary (−23.8%) / 5,122 secondary (−33.0%) vs M0 12,335/7,648;
  ref 10,178/5,550 (−17.5%/−27.4%). The ≥30% acceptance still holds on
  the governing secondary tokenizer; the checked-in file is left as the
  M2-at-landing record.
- Gates: fmt pass; snapshot + `tools::` contract tests pass (incl.
  `ref_schemas_resolve_to_the_inline_schemas`,
  `all_verbs_dispatch_under_both_schema_styles`); eval fixtures pass
  (nDCG@10 0.7520, navigated 1.0, routed 0.9167); clippy exits 0 with
  only pre-existing warnings in untouched crates; `cargo test
  --workspace` green except the environmental `hook_stop
  muse::no_muse_ancestor_is_silent`, which passes detached via
  `setsid` (54/54 hook_stop tests).
