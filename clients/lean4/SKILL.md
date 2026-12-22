---
name: lean4
description: "Develop and check Lean 4 proofs, including Rust via Charon and Aeneas. Search Braind for verification patterns across disciplines."
---

# Lean 4

Use Braind `attach` with `brains: ["lean4"]` and `think` with that brain and a focused question. Search for the verification field guide, proof tactics, Rust borrows, assembly contracts, robot trajectories, camera registration, tolerance stacks, electrical budgets or finite element certificates. Follow the source evidence. Save transferable methods in lean4 with strict evidence and keep current task status in its plan.

## End-to-End Verification Loop (`brain-verify` + `braind`)

1. **Triage the obligation.** Assemble a typed `VerificationBundle` (`question`, `subject_kind`, optional `candidate_claim`, `blocks`, optional `min_confidence`/`min_formal_roi`) and call `brains.verify { op: "triage", bundle }` (or `braind verify triage --bundle <file.json|-> [--profile <name> | --profiles <p1,p2,...>]`). Pass `profile` (`gemini` or `openai`) for one model or `profiles: ["gemini", "openai"]` to compare both fail-closed (`adjudicate_triage_pair`). Live triage requires **either** an API key (`~/.braind/gemini_api_key` `0600` / `GEMINI_API_KEY`; `~/.braind/openai_api_key` `0600` / `OPENAI_API_KEY`) **or** a local `openai_compat` decision model in `~/.braind/config.toml` (`fixture` is deterministic offline test data only; ask the user if neither is configured). It evaluates the pinned `VERIFY_RUBRIC_V1` battery and routes deterministically via `classify_triage` (`escalate_missing_evidence`, `escalate_low_confidence`, `tests_only`, `bounded_kani`, `pure_lean4`, `aeneas_lean4`, or `aeneas_plus_lean4`). Escalate or gather missing evidence before writing proofs; skip full proof on low-ROI plumbing.
2. **Author and commit proof sources with the code.** Isolate the pure Rust kernel or mathematical spec, freeze units, quantifiers, input authority, nonempty domain and a counterexample, and commit **`verify.toml`**, **`lean-toolchain`**, **handwritten `.lean`**, **`index.json`**, and **negative-control mutants** (`[[negatives]]`, each required to fail Lean with its diagnostic) alongside the code in git. **Never commit generated `.llbc`, Aeneas-generated `.lean`, or `.olean` artifacts.**
3. **Replay in disposable scratch.** Run `brains.verify { op: "replay", repo_root, manifest: "verify.toml" }` or standalone `braind verify replay verify.toml [--repo-root <dir>] [--no-negatives] [--timeout-secs <n>]` (inspect toolchain pins first with `brains.verify { op: "status" }` / `braind verify status`). On daemon (`brains.verify`) calls, local-only ops (`status`, `replay`, `freshness`) refuse execution when `[grpc] allow_remote = true`; the standalone `braind verify` CLI runs `brain-verify` directly on the local host without `allow_remote` gating. Replay runs Charon → `check_llbc` → Aeneas → Lean (`-j1 -M<memory_mib> -DwarningAsError=true`) → `ProofIndex` JSON audit (standard axioms only) → negative-control mutants (and optional `lake comparator --paranoid`) inside a fresh temporary directory and returns a SHA-256 `VerificationReceipt` plus `proof_evidence_refs`.
4. **Reference and maintain freshness in `braind`.** Cite verified theorems in `learn`/`relearn` (`fact`, `insight`, `decision`, `episode`) via `EvidenceType::Proof`: `{"type": "proof", "ref": "<rel-manifest.toml>#<Theorem>@<receipt_sha>"}` (hex prefix ≥ 6; `replay` emits 12-hex `proof_evidence_refs`). On daemon (`brains.verify`) calls, optionally pass `brain: "<name>"` (and optional `key`) to `triage`/`replay` to catalogue receipts in that brain's `verifications` exact collection; standalone `braind verify` does not take `brain`/`key` cataloguing flags. After editing covered Rust or Lean inputs, re-check with `brains.verify { op: "freshness", repo_root, receipt }` (or `{ brain, key }` on the daemon / `braind verify freshness --receipt <file.json|-> [--repo-root <dir>]`) and re-replay on drift.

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
