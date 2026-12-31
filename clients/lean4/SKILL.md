---
name: lean4
description: "Develop and check Lean 4 proofs, including Rust via Charon and Aeneas. Search Braind for verification patterns across disciplines."
---

# Lean 4

Use Braind `attach` with `brains: ["lean4"]` and `think` with that brain and a focused question. Search for the verification field guide, proof tactics, Rust borrows, assembly contracts, robot trajectories, camera registration, tolerance stacks, electrical budgets or finite element certificates. Follow the source evidence. Save transferable methods in lean4 with strict evidence and keep current task status in its plan.

## End-to-End Verification Loop (`braind-prove-rs` + `braind`)

1. **Inspect IR and triage (`braind-prove-rs`).** Call `braind-prove-rs.status`, then `braind-prove-rs.inspect_ir` (`repo_root`, `symbol`) to extract Pass A (Clippy/docs/IO), Pass B (Charon LLBC + Aeneas dry-run -> `supported_confirmed`/`blocked`/`unknown`), and Pass C (`-O0` MIR vs `-O2` LLVM-IR check provenance) strictly out-of-band in `$TMPDIR`. Then call `braind-prove-rs.triage` with a concise `ProofGoalSpec` (plus optional `ir`; or `braind verify triage --bundle <file.json|->`). Live triage requires 1 or 2 `zero_output_tokens == true` profiles (`gemini` or `openai` `/v1/decisions` only; local `openai_compat` is rejected at preflight — use `braind-decide` for `openai_compat`; `fixture` is offline test data only) and evaluates atomic positive-polarity `VERIFY_RUBRIC_V2` booleans. Outputs are uncalibrated probabilistic advisories — never proofs; inspect `calibration_notice`, `assessments`, `worst_contract_status`, and mandatory vs advisory `obligations`.
2. **Author and commit proof sources with the code.** Isolate the pure Rust kernel or mathematical spec, freeze units, quantifiers, input authority, nonempty domain and a counterexample, and commit **`verify.toml` (`brain-verify/manifest@2`)**, **`lean-toolchain`**, **handwritten `.lean`**, **`index.json`**, and **negative-control mutants** (`[[negatives]]`, each required to fail Lean with its diagnostic) alongside the code in git. **Never commit generated `.llbc`, Aeneas-generated `.lean`, or `.olean` artifacts.** Use `braind-prove-rs.check_spec` for optional bounded Kani vacuity checks and the `lean4` (`lean-beam-mcp`) server directly for interactive tactic stepping.
3. **Replay in disposable scratch.** Run `braind-prove-rs.replay` (`repo_root`, `manifest_path`) or standalone `braind verify replay verify.toml --repo-root <dir> [--no-negatives] [--timeout-secs <n>]`. All executing tools fail closed outside `$BRAIND_HOME/prove-rs.toml` `trusted_repo_roots` (empty by default) and acquire a host-user replay slot lock under `${XDG_STATE_HOME:-$HOME/.local/state}/braind-coord`. The CLI emits the `brain-verify/proof-receipt@2` directly. MCP returns it as `receipt`, including `receipt.proof_evidence_refs`. Both list `proof_evidence_refs` only when the verdict is `proved` and every negative control ran and passed (not after `--no-negatives`); otherwise the list is empty and `proof_evidence_withheld` says why.
4. **Reference and maintain freshness in `braind`.** Cite verified theorems in `brains.learn`/`brains.relearn` (`fact`, `insight`, `decision`, `episode`) via `EvidenceType::Proof`: `{"type": "proof", "ref": "<rel-manifest.toml>#<Theorem>@<receipt_sha>"}` (hex prefix ≥ 6; `replay` emits 12-hex `proof_evidence_refs`). After editing covered Rust or Lean inputs, re-check with `braind-prove-rs.freshness` (`repo_root`, `receipt`) or `braind verify freshness --receipt <file.json|-> --repo-root <dir>` and re-replay on drift.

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

## Interactive Authoring & Manual Replay

1. Freeze the intended statement, units, quantifiers, input authority, nonempty domain and a counterexample before proving. Use a trusted Lake workspace pinned by `lean-toolchain`.
2. Use the `lean4` MCP (Lean Beam). Pass `workspace: {root: "/absolute/lake/project"}` and `path: "Example.lean"` to `lean_sync` with `diagnostics_in_result: true`. Inspect `lean_goals`, edit source, sync again and release only your own workspace with `lean_drop_workspace`. The server can access local projects. Only load trusted code.
3. Replay with the pinned CLI and warnings as errors. Inspect the exact theorem, imports and `#print axioms`. Reject holes, unreviewed axioms and unexpected native dependencies in the solution. Separate model proof from input validity and physical evidence.
4. For Rust use `charon cargo --preset=aeneas` and `aeneas -backend lean name.llbc` in a disposable copy. For a small pure file see the installed example in `~/.local/share/braind/lean4/example`. Use `~/.local/share/braind/lean4/b89ab1e/backends/lean` as a Lake path dependency named `aeneas`, matching its toolchain. For single-file replay set `export LEAN_PATH="$PWD:$(cd ~/.local/share/braind/lean4/b89ab1e/backends/lean && lake env printenv LEAN_PATH)"`. Keep generated files untouched and prove a separate theorem including failures and machine bounds. Record exact compiler, options and external models. Kani is useful for bounded Rust harnesses.

For durable proof review, use `ProofIndex.lean` and `Hierarchy.lean` in the example directory. Keep the reviewed sources, versions, inputs, evidence and index together. Direct selected theorem links omit other dependencies and repeated uses. To transfer an old claim, first justify that the full property depends only on the recorded inputs and show that those inputs still agree. Missing coverage means unknown.

For untrusted submissions, start with a reviewer-controlled challenge project, toolchain, manifest and `comparator.json`. Use Lean 4.36's `lake comparator --paranoid` with Bubblewrap isolation. Keep challenge placeholders out of the solution. Require exact theorem names, statements and an explicit list of permitted axioms. Test a weaker statement as a negative control. A build failure or timeout is inconclusive. Search the `lean4` brain for “Lake comparator” for a checked example. The separate `lake check` command replays default targets without comparing their statements to a challenge.

From a writable scratch directory, copy the installed example, change to the copy and run the following commands. Use a bounded worker with room for Mathlib.

```sh
lake build
lean -j1 -DwarningAsError=true -o ProofIndex.olean ProofIndex.lean
LEAN_PATH=. lean -j1 -DwarningAsError=true Hierarchy.lean > actual.json
diff -u index.json actual.json
charon rustc --preset=aeneas --sysroot default -- --crate-type=lib --edition=2024 bound.rs
aeneas -backend lean bound.llbc
export LEAN_PATH="$PWD:$(cd ~/.local/share/braind/lean4/b89ab1e/backends/lean && lake env printenv LEAN_PATH)"
lean -j1 -DwarningAsError=true -o Bound.olean Bound.lean
lean -j1 -DwarningAsError=true BoundProof.lean
```
