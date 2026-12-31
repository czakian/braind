---
name: prove-rs
description: "Run spec-driven Rust IR inspection, VERIFY_RUBRIC_V2 triage, Kani vacuity checks, and clean-room Lean 4.36/Aeneas replay via braind-prove-rs."
---

# /skill:prove-rs

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** spec-driven verification of **Rust** functions using the standalone
  daemon-free `braind-prove-rs` MCP server (`status`, `inspect_ir`, `triage`,
  `check_spec`, `check`, `replay`, `freshness`). Keep raw `.llbc`, `.mir`, and `.ll`
  out of agent context windows; use the `lean4` (`lean-beam-mcp`) MCP server
  directly for interactive tactic stepping.
- **Loop:**
  1. `status`: check `lean`/`lake`/`charon`/`aeneas`/`kani`, `trusted_repo_roots`
     in `$BRAIND_HOME/prove-rs.toml`, and `max_concurrent_replays` in `coord.toml`.
  2. `inspect_ir`: extract Pass A (Clippy/docs/IO), Pass B (Charon LLBC +
     Aeneas dry-run -> `supported_confirmed`/`blocked`/`unknown`), and Pass C
     (`-O0` MIR vs `-O2` LLVM-IR check provenance) in `$TMPDIR`.
  3. `triage`: evaluate a concise `ProofGoalSpec` + IR with `VERIFY_RUBRIC_V2`
     (15 applicable atomic positive-polarity booleans; 1 or 2
     `zero_output_tokens == true` profiles). Outputs are uncalibrated
     probabilistic estimates — never proofs; inspect `calibration_notice`,
     `assessments[qid]`, `worst_contract_status`, and mandatory vs advisory
     `obligations`.
  4. `check_spec`: run bounded `cargo kani` harnesses. `vacuous` means a
     harness has no reachable check and `no_harnesses` that there is none to
     run; an assumption that removes only some paths is not detected.
  5. Prove in Lean 4 (`lean4` MCP) and commit `verify.toml`
     (`brain-verify/manifest@2`), `lean-toolchain`, handwritten `.lean`,
     `index.json`, and `[[negatives]]` mutants (never `.llbc`, Aeneas `.lean`,
     or `.olean`).
  6. `replay` (acquires host-user replay slot lock) returns `receipt.proof_evidence_refs`
     for `brains.learn`/`brains.relearn` (`evidence: [{type: "proof", ref: ...}]`).
     The list is empty unless the claims are proved and every negative control
     ran and passed.
  7. `freshness` validates a proof receipt against live files.
- **Security:** executing tools fail closed unless `repo_root` is under
  `$BRAIND_HOME/prove-rs.toml` `trusted_repo_roots` (empty by default). Child
  env clears API keys and `BRAIND_TOKEN`, but does not sandbox build scripts or
  proc-macros. Live triage requires a `zero_output_tokens == true` adapter
  (`gemini` or `openai` `/v1/decisions` API key; local `openai_compat` is
  rejected at preflight — use `braind-decide` for `openai_compat`).
  `profile: "fixture"` is offline test data only.

Fetch the evolving procedure from `skills/braind`:
`mcp__brains__think {query: "procedure prove-rs VERIFY_RUBRIC_V2 ProofGoalSpec replay", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — prove-rs` record (`mcp__brains__think {ref, view: "record"}` for its full
body).

For iteration use `check` with the same root and manifest as `replay`. Read
`profile.reused_receipt` and pass the inner `receipt` to `freshness`. Supply
`symbol` for direct and downstream theorem hints. Use `refresh: true` to
invalidate, or `replay` with `memoize: false` for independent validation.

## When to split a proof

Review handwritten modules at 1,000 lines or 10 seconds of positive compile
time. Run `braind verify replay <manifest> --no-memoize --timings --jobs N`
or use MCP `replay` with `memoize: false`. Both MCP `replay` and `check`
return `{profile, receipt}`. Read `profile.refactor_hint` when present,
including on a cache hit. Only save or pass the inner `receipt` to
`freshness`. Inspect `profile.modules` on a fresh replay
for `review_split`, `negative_ms`, `negative_runs` and `negative_rejections`.
Profile slow declarations before splitting. Minimize imports, keep shared
definitions small, failing helpers with their claims and composition proofs
downstream. For Rust controls that already report an exact
`unapproved axiom sorryAx in Namespace.theorem`, Braind builds the theorem's
import closure first. An independent proof rejection is still required.
Check `profile.deferred_module_builds` for earlier siblings avoided. A
survivor still faces the remaining modules and audit. Selected theorem
edges alone cannot justify skipping a proof.

Declare handwritten files in `copy_sources`, order `[[lean_modules]]` by
imports and bind each `expected_prop_module` to its defining file. Keep the
full audit, exact statements, axiom policy, reviewed index and all mutants.
Compare cold elapsed time at the same worker limit. Require one complete
fresh receipt. Never copy proof artifacts manually or between replays.

If the shared base imports the full generated root, every downstream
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
