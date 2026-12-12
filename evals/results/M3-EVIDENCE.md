# M3 evidence note — Envelope payload dedupe

Milestone: M3 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11.

## Design

1. **View query by reference.** `brain_core::query_ref` (`vq1:` + first
   16 hex of SHA-256 over the query's canonical JSON) is carried on the
   search envelope as `query_ref`; the full `query` echo is omitted in
   the default hashed mode. The bounded live preview (`result`) stays
   inlined unchanged. Full query is returned only on `follow`
   (`result`/`record` views) and remains rerunnable via `braind:query`.
   Rollback/compat: `BRAIND_VIEW_ECHO=full` restores the full echo on
   search envelopes for one release (charged cost identical, below).
2. **Follow verification.** `think` follow accepts `query_ref`; the
   view bridge recomputes it from the stored query and refuses loudly
   on mismatch — a tampered/unknown ref never runs a substituted
   query (follow never accepts a client-supplied query at all).
3. **Dedupe + lead trim.** Lead notes are bounded to 80 chars
   (`MAX_LEAD_NOTE_CHARS`, ellipsis on a char boundary; `kind`/`target`
   untouched). Duplicate leads (same kind+target; the target embeds
   its brain, so different brains never merge) are dropped within an
   envelope and across a `ThinkResponse` page, first occurrence wins.
   Pointer/brain/follow fields keep their wire shape: existing daemon
   tests assert `follow.ref`/`record`, so removing them would break
   pointer-parsing clients — dedupe is applied where the shape allows.

## Acceptance measurement (routing fixture, token-audit envelope-cost)

Baseline measured on this checkout before the change (M1 corrected
accounting; audit extended to split query vs result echo):

| metric | baseline (full echo) | M3 hashed | M3 full (compat) |
|---|---|---|---|
| charged cost (corrected tokens, 93 envelopes) | 20,592 | 18,143 | 20,592 |
| view query echo (est_tokens) | 1,422 | 0 | 1,422 |
| view query_ref (est_tokens) | 0 | 125 | 125 |
| view result preview (est_tokens) | 1,597 | 1,597 | 1,597 |

Charged drop: **2,449 tokens (−11.9%)**, which exceeds the entire
M0-measured query-echo share priced in corrected tokens (1,422 est ≈
2,449 charged after the 20-char ref). The result preview is unchanged
by design (scope-out); counting it as "echo" would require removing
the bridge's live preview, which M3 explicitly forbids. Full mode
reproduces the baseline charged cost exactly (rollback).

Checked-in: `evals/results/envelope-cost-m3.json` (hashed, default).
Commands:

```bash
cargo run -q -p brain-evals --bin token-audit -- envelope-cost --out evals/results/envelope-cost-m3.json
BRAIND_VIEW_ECHO=full cargo run -q -p brain-evals --bin token-audit -- envelope-cost # 20,592
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
```

## Tests

- Unit (brain-core): query_ref stable across serialisation round-trips,
  sensitive to sql/params.
- Unit/contract (brain-search envelope): hashed mode omits `query`,
  carries 20-char `query_ref`, full mode restores it and costs more;
  lead notes bounded (incl. CJK char boundary); dedupe never merges
  different brains.
- Daemon/integration (`crates/braind/tests/daemon.rs` view test, one
  old-shape assertion updated to the M3 contract): search envelope has
  no `query`, follow with `query_ref` returns the identical rows as
  the pre-change path and the full query, tampered `vq1:000…` refuses
  with "does not match".
- tools/list golden regenerated deliberately for the new `query_ref`
  follow arg (`UPDATE_GOLDEN=1`); no verb added/removed.

## Gates

- `cargo fmt --all --check`: pass.
- Eval fixtures: nDCG@10 0.7465 ≥ 0.746, navigated 1.0000, routed
  0.9167 ≥ 0.916 — unmoved.
- clippy/test: see final run in the delivery report (pre-existing
  warnings/failures inherited from M0–M2 notes are not M3's).

## Fresh verification (2026-12-11, this session)

M3 was already implemented in the dirty checkout (not redone); re-verified
end-to-end with no code edits. Token audit reproduced byte-identically:
hashed charged 18,143 vs full-compat 20,592 (drop 2,449, -11.9%, exceeds
the M0 query-echo share 1,422 est-tokens); `cmp` of fresh hashed audit
against checked-in `envelope-cost-m3.json` identical. Eval gate passed:
nDCG@10 0.7520 >= 0.746, navigated 1.0000, routed 0.9167 >= 0.916.
Targeted tests passed: brain-core view (1), brain-search envelope/lib
(5/20), braind daemon view tests (3, incl. tampered query_ref refusal).
`cargo fmt --all --check` clean. Clippy exits 0 with 23 pre-existing
warnings (none in M3 files). Full `cargo test --workspace` in-session
fails only the known muse-ancestor hook_stop test; detached via setsid
that suite passes (54/54) but the run then fails one unrelated test,
braind migrate `v0_brains_import_as_entities_with_aliases_and_canonical_links`
(embed-text format v2 from later-milestone dirty code, outside M3 scope).
