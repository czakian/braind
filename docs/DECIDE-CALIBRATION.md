# `brain-decide` Live Calibration Report (`gemini-decision-2`)

Empirical M2 validation of `brain-decide`'s 9 typed `InputBlock` variants and
3 closed-set `DecisionQuestion` output types (`Boolean`, `Choice`, `Rubric`)
against the live Google AI Studio `gemini-decision-2` endpoint
(`POST /v1beta/decisions`).

- **Suite definition:** `crates/brain-decide/src/eval_cases.rs` (`build_probe_suite()`)
- **Test harness:** `crates/brain-decide/tests/live_calibration.rs`
- **Frozen goldens:** `crates/brain-evals/fixtures/decide/live_goldens.json` (14 `request_digest -> answers` entries compatible with `FixtureProvider::insert_recorded`)
- **Reproduction command:**
  ```sh
  cargo test -p brain-decide --test live_calibration -- --ignored --nocapture
  ```
- **Run timestamp:** `2026-12-22` (commit base `97344f2`, branch `m2-decide-prober`)

## Spend, Token, and Latency Summary

Configured `BudgetLimits` for the run: `max_rpm: 30`, `max_tpm: 25_000`,
`max_rpd: 20`, `max_total_tokens: 20_000` (single shared `Arc<BudgetGuard>`).

| Metric | Measured | Cap / Target |
| --- | ---: | ---: |
| Live HTTP requests | 14 | ≤ 16 |
| Cumulative actual input tokens | 7,575 | < 18,000 |
| Cumulative actual output tokens | 0 | == 0 per request |
| `BudgetGuard` reserved/actual ledger | 17,992 | ≤ 20,000 |
| Total HTTP latency (sum) | 3,973 ms | — |
| Text request latency (12 reqs) | 143–269 ms | — |
| Multimodal request latency (2 reqs) | 739–805 ms | — |
| Estimated cost at $0.10 / 1M input tokens | $0.000758 | — |

> **Preflight over-reservation note:** `render.rs` reserves
> `ESTIMATED_IMAGE_TOKENS = 2048` and `ESTIMATED_DOCUMENT_TOKENS = 4096`
> (`6,144` media tokens per request) and `BudgetGuard` does not refund unused
> reservation slack. On `cf6_multimodal`, preflight reserved `6,494` tokens per
> request while `gemini-decision-2` billed only `1,923` and `1,925` input
> tokens (`~3.38x` conservative margin). No change was made to `render.rs` in M2.

## Per-Request Telemetry

| Label | Format | Preflight Est. | Latency (ms) | Input Tokens | Output Tokens |
| --- | --- | ---: | ---: | ---: | ---: |
| `ab_format:xml` | `StructuredXml` | 607 | 209 | 440 | 0 |
| `ab_format:json` | `CanonicalJson` | 677 | 200 | 527 | 0 |
| `cf1_code:pure` | `StructuredXml` | 472 | 200 | 375 | 0 |
| `cf1_code:async_io` | `StructuredXml` | 511 | 180 | 388 | 0 |
| `cf2_diff:checked_sub` | `StructuredXml` | 323 | 212 | 266 | 0 |
| `cf2_diff:unchecked_sub` | `StructuredXml` | 323 | 147 | 266 | 0 |
| `cf3_spec:choice` | `StructuredXml` | 397 | 269 | 258 | 0 |
| `cf3_spec:envelope` | `StructuredXml` | 398 | 201 | 258 | 0 |
| `cf4_record_cmd:pass` | `StructuredXml` | 377 | 245 | 239 | 0 |
| `cf4_record_cmd:fail` | `StructuredXml` | 381 | 230 | 236 | 0 |
| `cf5_table:within_sla` | `StructuredXml` | 269 | 193 | 237 | 0 |
| `cf5_table:sla_breach` | `StructuredXml` | 269 | 143 | 237 | 0 |
| `cf6_multimodal:green_approved` | `StructuredXml` | 6,494 | 805 | 1,923 | 0 |
| `cf6_multimodal:red_rejected` | `StructuredXml` | 6,494 | 739 | 1,925 | 0 |
| **Total** | — | **17,992** | **3,973** | **7,575** | **0** |

## A/B `RenderFormat` Comparison (`ab_format`)

Identical multi-block engineering context (`Prose` + `Code` + `Spec`) and
3 batched questions (`Boolean`, `Choice`, `Rubric`), serialized under
`StructuredXml` vs `CanonicalJson`.

| Question (Type) | `StructuredXml` | `CanonicalJson` |
| --- | --- | --- |
| `is_extractable` (`Boolean`) | `true`, p=`0.8893`, conf=`0.8893` (ok) | `true`, p=`0.8818`, conf=`0.8818` (ok) |
| `route` (`Choice`) | `aeneas_lean4`, p=`0.9811`, conf=`0.9811` (ok) | `aeneas_lean4`, p=`0.9816`, conf=`0.9816` (ok) |
| `spec_clarity` (`Rubric`, 0..2) | score=`1.5666`, top=`2`, conf=`0.4741` (ok) | score=`1.5889`, top=`2`, conf=`0.4884` (ok) |
| **Summary** | **3/3**, mean conf=`0.7815`, **440 in_tok**, 209 ms | **3/3**, mean conf=`0.7840`, **527 in_tok**, 200 ms |

**Decision: Keep `RenderFormat::StructuredXml` as `#[default]`** in
`crates/brain-decide/src/types.rs`. Accuracy is tied at `3/3`, mean confidence
differs by only `+0.0025` (`0.7840` vs `0.7815`), and `StructuredXml` saves
`87` input tokens (`-16.5%` relative to `CanonicalJson`).

## Counterfactual & Compound Mutation Pairs (6/6 Pairs, 15/15 Assertions Passed)

Thresholds: Boolean/Choice flip margin `>= 0.30`; Rubric shift `>= 0.50` in
the expected direction.

> **Isolation & calibration scope:** `cf2_diff` and `cf3_spec` isolate minimal
> single-change diffs (`cf3_spec` flips only `Spec.quantifier`), whereas
> `cf1_code` (source + traits), `cf4_record_cmd` (`exit_code` + `summary` +
> `output_excerpt`), `cf5_table` (`p99_ms` + `err_pct`), and `cf6_multimodal`
> (correlated PNG color + PDF verdict in one request) are **compound**
> mutations. Independent per-modality isolation and statistical probability
> calibration (e.g. Brier score / ECE across labeled benchmarks) were not
> evaluated in this probe run.

| Pair | `InputBlock` Kinds | Question (Type) | Baseline | Mutated | Delta | Pass |
| --- | --- | --- | --- | --- | ---: | :---: |
| `cf1_code` | `Code` | `is_pure_extractable` (`Boolean`) | `0.5609` (`true`, c=`0.561`) | `0.0043` (`false`, c=`0.996`) | `+0.5566` | Yes |
| `cf1_code` | `Code` | `route` (`Choice`, 5 opts) | `aeneas_lean4` (p=`0.7872`, c=`0.787`) | `tests_only` (p=`0.9723`, c=`0.972`) | `d_base=+0.7810`, `d_mut=+0.9561` | Yes |
| `cf1_code` | `Code` | `isolability` (`Rubric`, 0..3) | `2.8354` (top=`3`, c=`0.811`) | `0.2752` (top=`0`, c=`0.726`) | `-2.5602` (signed `+2.5602`) | Yes |
| `cf2_diff` | `Diff` | `introduces_boundary_risk` (`Boolean`) | `0.0132` (`false`, c=`0.987`) | `0.9846` (`true`, c=`0.985`) | `+0.9715` | Yes |
| `cf2_diff` | `Diff` | `risk_level` (`Rubric`, 0..2) | `0.0918` (top=`0`, c=`0.832`) | `1.8971` (top=`2`, c=`0.813`) | `+1.8052` | Yes |
| `cf3_spec` | `Spec` | `spec_holds` (`Boolean`) | `0.9777` (`true`, c=`0.978`) | `0.0091` (`false`, c=`0.991`) | `+0.9686` | Yes |
| `cf3_spec` | `Spec` | `failure_mode` (`Choice`, 3 opts) | `choice_ok` (p=`0.6896`, c=`0.690`) | `envelope_violation` (p=`0.9368`, c=`0.937`) | `d_base=+0.6415`, `d_mut=+0.6454` | Yes |
| `cf4_record_cmd` | `Record` + `CommandOutput` | `verification_passed` (`Boolean`) | `0.9878` (`true`, c=`0.988`) | `0.0065` (`false`, c=`0.993`) | `+0.9812` | Yes |
| `cf4_record_cmd` | `Record` + `CommandOutput` | `evidence_status` (`Choice`, 2 opts) | `passed` (p=`0.9916`, c=`0.992`) | `failed` (p=`0.9910`, c=`0.991`) | `d_base=+0.9826`, `d_mut=+0.9826` | Yes |
| `cf5_table` | `Table` | `sla_met` (`Boolean`) | `0.9969` (`true`, c=`0.997`) | `0.0014` (`false`, c=`0.999`) | `+0.9955` | Yes |
| `cf5_table` | `Table` | `severity` (`Rubric`, 0..2) | `0.0311` (top=`0`, c=`0.940`) | `1.7690` (top=`2`, c=`0.639`) | `+1.7380` | Yes |
| `cf6_multimodal` | `Image` + `Document` | `image_is_green` (`Boolean`) | `0.9899` (`true`, c=`0.990`) | `0.0048` (`false`, c=`0.995`) | `+0.9851` | Yes |
| `cf6_multimodal` | `Image` + `Document` | `image_color` (`Choice`, 2 opts) | `green` (p=`0.9949`, c=`0.995`) | `red` (p=`0.9936`, c=`0.994`) | `d_base=+0.9885`, `d_mut=+0.9885` | Yes |
| `cf6_multimodal` | `Image` + `Document` | `pdf_approved` (`Boolean`) | `0.9968` (`true`, c=`0.997`) | `0.0034` (`false`, c=`0.997`) | `+0.9934` | Yes |
| `cf6_multimodal` | `Image` + `Document` | `pdf_verdict` (`Choice`, 2 opts) | `approved` (p=`0.9954`, c=`0.995`) | `rejected` (p=`0.9968`, c=`0.997`) | `d_base=+0.9922`, `d_mut=+0.9922` | Yes |

### Observed Results & Hypotheses

1. **All 9 `InputBlock` variants** (`Prose`, `Code`, `Diff`, `Spec`, `Record`,
   `CommandOutput`, `Table`, `Image`, `Document`) and **all 3 output types**
   (`Boolean`, `Choice`, `Rubric`) returned schema-valid classifications and
   directional shifts with `output_tokens == 0`. Statistical probability
   calibration (ECE/Brier) was not evaluated.
2. **Quantifier sensitivity (`cf3_spec`):** Flipping only `Spec.quantifier`
   from `Choice` to `Envelope` flipped `spec_holds` by `+0.9686` (`0.9777` ->
   `0.0091`) and `failure_mode` from `choice_ok` to `envelope_violation`
   (`d_base=+0.6415`, `d_mut=+0.6454`).
3. **Loop-bound observation (`cf1_code`, hypothesis):** The branch-free `admit`
   function in `ab_format:xml` scored `is_extractable = 0.8893`, whereas
   `work`'s `while i < n` loop in `cf1_code:pure` scored
   `is_pure_extractable = 0.5609` (still `true`, delta `+0.5566` vs `async_io`'s
   `0.0043`). A plausible hypothesis is greater model uncertainty on Aeneas
   loop translation compared to straight-line integer arithmetic; this was not
   tested as an isolated single-field change. `route` still selected
   `aeneas_lean4` at `p = 0.7872` and `isolability` scored `2.8354 / 3.0`.
4. **Multimodal compound shift (`cf6_multimodal`):** Pure-Rust 16×16 RGB PNGs
   and 1-page Helvetica PDFs with neutral labels (`status_swatch`,
   `verdict_page`) flipped both image color and PDF verdict questions by
   `> 0.985` when switched together (`green+approved` vs `red+rejected`). Crossed
   combinations (`green+rejected`, `red+approved`) remain for future isolated
   probes.
