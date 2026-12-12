---
name: lean4
description: "Develop and check Lean 4 proofs, including Rust via Charon and Aeneas. Search Braind for verification patterns across disciplines."
---

# Lean 4

Use Braind `attach` with `brains: ["lean4"]` and `think` with that brain and a focused question. Search for the verification field guide, proof tactics, Rust borrows, assembly contracts, robot trajectories, camera registration, tolerance stacks, electrical budgets or finite element certificates. Follow the source evidence. Save transferable methods in lean4 with strict evidence and keep current task status in its plan.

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
