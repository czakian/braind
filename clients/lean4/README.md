# Lean 4 and Rust proofs for agents

Run these commands from the Braind root on Linux x86-64. This client installation also publishes the shared [global instructions](../../AGENTS.md) through the standard [agents installer](../agents/install.sh). It preserves existing daemon configuration, authentication, systemd units and unrelated harness registrations. The verification command leaves global instructions unchanged.

```sh
./install.sh --lean4 --dry-run
./install.sh --lean4
./install.sh --lean4 --check
```

Use a normal user account with the standard home directories for Codex, Antigravity (`agy`), Claude Code and Muse. All four commands, Rustup with stable Cargo, git, curl, tar, zstd, sha256sum, rg, timeout and a working C toolchain must be available. Include `~/.local/bin` and Cargo’s bin directory on the harness PATH. The initial install requires network access and several GiB for Lean, Rust compiler support and the Mathlib closure.

Both installation and verification use a private temporary directory under `/var/tmp` by default. Set `TMPDIR` to choose another writable filesystem for Cargo, Lean and Charon. Check your user quota as well as free space if Charon produces incomplete JSON or Lean cannot write an object file. The check validates `bound.llbc` before invoking Aeneas because Charon can return success after a short write.

The installer runs each harness’s user-level MCP registration command only for an absent `lean4` server. A conflicting or disabled entry stops installation. The shared [skill](SKILL.md) links through `~/.agents/skills/lean4` to the installed copy, so no link depends on a temporary checkout. Start a fresh harness session for discovery. Re-running the installer resumes a partial installation. `--check` verifies configuration, skill contents, the Rust proof and each configured stdio connection. It initializes Beam, lists tools, syncs a real Lean file, checks diagnostics and drops its own temporary workspace. It makes no hosted model requests.

## Tools and trust

* [Lean 4.36.0](https://github.com/leanprover/lean4/releases/tag/v4.36.0) includes Lake and [Lean Beam MCP](https://github.com/leanprover/lean-beam/blob/main/docs/MCP.md). Use the shared server for local interactive feedback. Each request names a trusted absolute workspace. The registered binary is pinned independently of the harness working directory. Existing Elan defaults are preserved. Prefer a project toolchain file.
* [Aeneas nightly b89ab1e](https://github.com/AeneasVerif/aeneas/releases/tag/nightly-2026.12.12-b89ab1e) bundles Charon `f981ec142c425fd41aa6b1087112af0cb55c9409` and the Lean backend. Its compiler is Rust nightly 2026-11-25. The installer checks the release archive SHA-256 before unpacking and fetches only relevant Mathlib and Batteries imports. Upstream archives, compiler, translator and library models remain trusted. If dependencies have been removed, clear the installer’s `~/.local/share/braind/lean4/b89ab1e/.cache-ready` marker and rerun.
* [The example](example/) translates an actual unsigned Rust comparison, regenerates the definitions, compiles them and proves the result iff the natural number order holds. A returned error is different from returning false. For larger crates follow the [Aeneas instructions](https://github.com/AeneasVerif/aeneas#usage), review unsupported constructs and audit opaque calls. [Kani](https://model-checking.github.io/kani/install-guide.html) is a separate optional bounded Rust checker.
* Use the pinned command line for reviewed proof replay, with exact statements and axiom review. The smoke test checks a known artifact. For untrusted submissions use isolated [challenge comparison](https://lean-lang.org/doc/reference/latest/ValidatingProofs/). Memory limits do not isolate source execution. The Aeneas proof used about 2.5 GiB peak RSS on the test host. Run serially under an OS resource limit with headroom.

## Compare the statement and the proof

Lean 4.36 includes `lake comparator --paranoid`. Prepare a reviewed challenge module and a separate solution module with a pinned toolchain, a manifest and a reviewer-controlled `comparator.json`. Use `lake help comparator` for the format. It compares the named statements, checks permitted axioms and runs the default kernel and five bundled external checks. It needs working Bubblewrap isolation on this Linux host. Keep challenge placeholders out of the solution. The separate `lake check` command checks the default targets. A statement can pass that command while answering a different question.

Record the exact inputs, exported declarations, versions, verifier result and authority that validated it. An intact log alone establishes neither success nor applicability to a particular use. In the shared `lean4` brain search for “Lake comparator” for a worked comparison, a rejected change to the specification, and measured replay costs.

## Reuse and change impact

For normal iteration, use `braind verify check verification/verify.toml`.
MCP `check` and `replay` both return `{profile, receipt}`. Read
`profile.refactor_hint` when present and see the
[module layout guide](../../verification/README.md#splitting-lean-modules-for-faster-replay).
For independent verification, `./install.sh --lean4 --verify-braind` builds
this checkout's standalone verifier and runs the complete manifest test
without memoization, including negative controls and baseline drift checks.

[Hierarchy.lean](example/Hierarchy.lean) proves an 850 mA project bound from a panel, an assembly and two uses of one receiver theorem. The system result needs a wiring equation. A separate proof transfers a current budget across a mount edit while a clearance claim fails. The general reuse theorem requires proof that the chosen inputs determine the property on every admissible snapshot. A missing dependency cannot establish that premise.

[ProofIndex.lean](example/ProofIndex.lean) uses Lean's declaration and axiom APIs. The installer rebuilds all seven theorems and compares the [index](example/index.json) to the expected statements, selected direct dependencies and transitive axioms. To adapt it, import ProofIndex and pass your declaration names to `printProofIndex` as in the example. Preserve the source files with the result.

The index is a discovery aid. Pretty-printed types can hide definitions. Selected direct edges collapse repeated uses and can omit intermediate dependencies. A consuming system must bind actual occurrences, evidence, rule content, trusted inputs and their versions independently. An unchanged theorem can need a new application. Never infer engineering approval or independence from this index alone.

## Search and seed Braind

On an existing installation attach `lean4` and run `think` with that brain. Try “shared datum error despite an exact inverse” or “mutable borrow backward function”. Follow evidence from the answer into a source chunk. The [guides](research/) pair checked primary-source links with concise summaries.

For a new Braind host, seed the 19 source and summary pairs once with the existing corpus importer.

```sh
braind corpus import clients/lean4/research --brain lean4 --create \
  --description "Lean 4 proof techniques and reusable verification examples for Rust and multidisciplinary engineering"
```

Normal import skips matching titles. Review changes before using the importer's update option. Keep new transferable methods and project-derived examples in `lean4` with evidence. Leave current plans and engineering approvals with the relevant project.

| Guide | Use it for |
| --- | --- |
| [Techniques](research/techniques.md) | Tactics, Mathlib search, proof and statement review |
| [Rust](research/rust.md) | Aeneas, Kani, Verus and trust boundaries |
| [Composition](research/composition.md) | Shared inputs, assume-guarantee contracts, refinement |
| [Robotics](research/robotics.md) | Continuous motion, differential invariants and path certificates |
| [Vision](research/vision.md) | Camera calibration, registration and visual fidelity |
| [Manufacturing](research/manufacturing.md) | Dimensional contracts, process traces and metrology |
| [Mechanics](research/mechanics.md) | Solver certificates, loads and thermal modeling |
| [Electrical](research/electrical.md) | Connectivity, budgets, transitions and circuit models |
| [Mathematics](research/mathematics.md) | Entropy reductions, analytic hypotheses and countable approximations |
| [AI proof search](research/proof-search.md) | Premise retrieval, proof sketches, benchmark and specification audits |
| [Algorithm verification](research/algorithms.md) | Loop invariants, total correctness, refinement and cost |
| [Pathfinding](research/pathfinding.md) | Dijkstra, A*, optimality certificates and unreachable targets |
| [Robot planning](research/robot-planning.md) | Feedback funnels, temporal tasks and resource-dependent decisions |
| [Optimization](research/optimization.md) | Convex reductions, duality, infeasibility and solver certificates |
| [Concurrency](research/concurrency.md) | Replicated data, merge semantics, linearizability and invariants |
| [Digital logic](research/digital-logic.md) | Bit-vector arithmetic, circuit certificates and trace equivalence |
| [Probability](research/probability.md) | Concentration, adaptive sampling, sequential tests and stopping |
| [Physical units](research/units.md) | Dimensional analysis, conversion factors and scale invariance |
| [Rust and graph proofs](research/transfer.md) | Combine an extracted resource check with a certified route |

## Borrow a method from another discipline

Search once for the application and again for the mathematical obligation. For example, a service sequence that minimizes effort can borrow a shortest-path certificate. A completion deadline needs the opposite local inequality on precedence constraints. Two repair histories that reach the same step may leave different resources available. The [replayable Rust and Lean study](transfer/README.md) works through these distinctions and includes a negative test.

The December 2026 expansion draws on published papers, dated preprints and public formalizations. Each guide identifies which results were reported, which artifacts were inspected and what remains to prove before applying the method elsewhere. The notes are a curated reading guide. Follow the linked paper and exact declaration when a result matters to a design decision.

To disconnect Beam use `codex mcp remove lean4`, `agy mcp remove lean4`, `claude mcp remove lean4 -s user` and `muse mcp remove lean4 --user`. The shared toolchains, guides, skills and knowledge partition are independently reusable. Check other project dependencies before retiring them.
