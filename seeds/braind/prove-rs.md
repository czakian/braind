---
title: Procedure — prove-rs
kind: skill
topics: ["braind/prove-rs", "lean4/verification"]
tags: ["prove-rs", "rust", "lean4", "aeneas", "kani", "verify-rubric-v2"]
evidence: [{"type": "command", "ref": "braind-prove-rs status", "expect": "JSON toolchain probe, trusted_repo_roots, and coord.toml max_concurrent_replays"}]
---

Spec-driven Rust verification via standalone daemon-free `braind-prove-rs`
(keeps raw `.llbc`/`.mir`/`.ll` out of context; use `lean4` MCP for tactics).

1. `status`: checks `lean`/`lake`/`charon`/`aeneas`/optional `kani`,
   `$BRAIND_HOME/prove-rs.toml` `trusted_repo_roots` (empty = fail-closed),
   and `<coord_dir>/coord.toml` `max_concurrent_replays`.
2. `inspect_ir {repo_root, symbol, package?}`: extracts Charon LLBC, `-O0` MIR
   vs `-O2` LLVM-IR, Clippy, and `aeneas -backend lean` dry-run in `$TMPDIR`.
   Read `coverage`, `checks`, `loop_obs`, `fan_in_obs`, bounded `pretty_llbc`.
3. `triage {spec, ir?, profile|profiles}`: scores `VERIFY_RUBRIC_V2` booleans
   (advisory, uncalibrated). Live triage needs `zero_output_tokens == true`
   (`gemini`/`openai` `/v1/decisions` only; `openai_compat` rejected — use
   `braind-decide`; `fixture` is offline). Read `worst_contract_status`, `obligations`.
4. `check_spec`: bounded `cargo kani` harness/vacuity run in a trusted repo.
5. Prove via `lean4` MCP; commit `verify.toml` (`manifest@2`),
   `lean-toolchain`, handwritten `.lean`, `index.json`, `[[negatives]]`.
   Never commit `.llbc`, Aeneas `.lean`, or `.olean`.
6. Freeze the specification with `braind verify baseline freeze <manifest.toml>
   --repo-root <dir> --out <spec_baseline.json>` and review baseline changes.
   Check it with `braind verify baseline check --baseline <file>`.
7. Independent mutants use idle host slots. Set `jobs` (`--jobs N`) to cap
   them. CLI and MCP reuse matching negative diagnostics and Aeneas
   translation traces by default. Baseline proofs and Charon run fresh.
   Use `refresh: true` (`--refresh`)
   to invalidate matching checks or `memoize: false` (`--no-memoize`) to run
   independently. Use an independent run for final clean-room validation.
8. MCP `replay` returns `{profile, receipt}`. Save only the inner receipt
   and cite `receipt.proof_evidence_refs`
   (`<manifest>#<Theorem>@<sha12>`) for `brains.learn`/`relearn`
   (`type: "proof"`). Re-check with `freshness` after edits.
9. During iteration, `check` uses the same arguments as `replay` and returns
   `{profile, receipt}`. A hit validates the previous complete receipt
   against the current inputs and tool installation without taking a replay
   slot. Pass the inner receipt to `freshness`. Set `symbol` to an exact
   target to list directly bound proofs and selected downstream dependents.
   These lists guide review only. Use `--require-fresh` for a CLI exit gate.
10. Read `profile.refactor_hint` on both calls, including a cache hit.
    Review a handwritten module at 1,000 lines or 10 seconds of positive
    compile time. Use `--timings` to find high cumulative `negative_ms` and
    frequent rejections. Profile slow declarations and minimize shared
    imports. For Rust controls that expect the exact diagnostic
    `unapproved axiom sorryAx in Namespace.theorem`, replay builds the
    theorem's import closure first. Early credit still requires an
    independent rejection in that theorem's module. Inspect
    `profile.deferred_module_builds` for avoided builds. Keep failing
    helpers beside their theorems, register files and proposition origins,
    preserve all controls and the full audit, and compare complete
    `--no-memoize` runs at the same worker limit.
11. If the shared base imports the full generated root, every downstream
    proof becomes dirty when that root changes. For flat Aeneas output,
    declare named `rust_extract.lean_partitions`, import just the common
    prelude in the base, and import narrow groups in proof families.
    For a generated group that calls earlier groups, list them in `imports`.
    The root re-exports every group by default. If the final definitions
    need fewer imports, set `rust_extract.lean_root_imports` to the groups
    they need (`[]` for the prelude alone). Import other groups directly
    in consuming proofs. Count all generated builds, including new groups.
    The prelude is implicit. Keep helpers that can fail on a control with its
    target theorem. Measure extra Lean starts as well as saved proof builds.
    Check `proof_imports`, `generated_imports`
    and `negative_reuses` in `profile.modules`. Braind can privately copy an
    isolated prerequisite with identical source and unchanged transitive
    imports within one replay. The targeted proof always runs on a cold
    control. Compare with `--no-memoize --no-proof-reuse` or MCP
    `memoize: false` and `reuse_proofs: false`. Add `--no-partition`
    (`partition_generated: false`) to compile the original extraction as
    one module. Require identical complete receipts for the same inputs.
