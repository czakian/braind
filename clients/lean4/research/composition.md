---
title: "Compose assumptions across assemblies and check refinements"
kind: insight
tags: ["lean4", "composition"]
summary: "Derive each child assumption from the parent environment and earlier guarantees, then prove the new parent condition including wiring, shared resources and occurrences. Two true implications in a cycle do not supply a starting fact. A replacement must admit all intended environments. Model shared causes once. ScenicProver separates a union bound on events from independence of evidence procedures. Use LeanLTL for temporal properties or an external search followed by a small verified checker, following the linarith reconstruction pattern."
---

# Compositional engineering verification

## State the boundary and discharge assumptions

Represent a component through a behavior space with typed ports, environmental variables and a contract `(A, G)`. An implementation satisfies the contract when every behavior satisfying `A` also satisfies `G`. Distinguish composition of different components from conjunction of several viewpoints on one component. A replacement should accept at least the old environments and provide guarantees sufficient for the old obligation. Guarantee strengthening alone is insufficient if the replacement also narrows its assumptions. Preserve normalization and saturation conditions when implementing algebraic operators from [Benveniste, Caillaud and Passerone’s contract theory](https://arxiv.org/html/0706.1456v2).

At each assembly boundary, prove that parent assumptions and correctly ordered child guarantees establish every child assumption, then prove the parent guarantee. Keep mounting relations, unit conversions, coordinate transforms and shared resource equations explicit. AGREE implements this architectural approach for synchronous AADL models, including restrictions that prevent unsound circular reasoning. Its published quad-redundant flight-control example demonstrates hierarchical requirement proofs, not a proof of arbitrary physical assemblies. See [Requirements Analysis of a Quad-Redundant Flight Control System](https://loonwerks.com/publications/pdf/backes2015nfm.pdf).

## Work a small composition before generalizing

For a hypothetical assembly, child contracts bound two masses by two and three kilograms. The parent supplies the relation that installed mass is their sum, obtaining a five-kilogram bound. A separate support contract may turn that bound into a deflection bound, and a geometric relation may turn deflection into clearance. Each implication needs its own assumptions about loading, material and geometry.

This illustrative Lean proof shape exposes the interface obligation. It was not compiled in this research task.

```lean
theorem seriesContract {A₁ G₁ A₂ G₂ : Prop}
    (left : A₁ → G₁) (wire : G₁ → A₂)
    (right : A₂ → G₂) : A₁ → G₂ :=
  fun h => right (wire (left h))
```

The counterexample is a support rated for four kilograms. Both child mass contracts can hold while the assembled design violates the support assumption. Likewise, `A → B` and `B → A` do not establish either proposition. Model shared supply loss, datum error or environmental exposure once at their common ancestor. Redundant children do not justify multiplying failure probabilities without an independence argument.

For rapid contract exploration, [Pacti’s implemented contract operations](https://github.com/pacti-org/pacti) provide composition, quotient and refinement in a Python package. Treat its computed results as candidates requiring an additional checking boundary when Lean assurance is required.

## Reuse existing Lean artifacts within their scope

[LeanLTL’s traffic-light example](https://github.com/UCSCFormalMethods/LeanLTL/blob/main/LeanLTLExamples/TrafficLights.lean) contains actual Lean safety and eventual-green proofs over explicit transition and arrival assumptions. This is a reusable temporal reasoning pattern. It does not establish that a particular controller or physical light satisfies those assumptions.

The [ScenicProver research preprint](https://arxiv.org/html/2511.02164v2) reports implemented export of component and refinement obligations to LeanLTL, with user proofs checked through the Lean REPL. Direct component verification covers a loop-free Scenic subset. Its assurance trees can also contain tests and external assumptions. The composition rules use a union bound for event probabilities, while confidence multiplication depends on an explicit independence assumption about evidence procedures. The paper leaves the simulation-to-reality gap outside its guarantee. Do not describe the entire translator, contract calculator or assurance tree as kernel-verified.

## Build reusable computations around small checks

Use Rust for artifact ingestion, provenance, geometry extraction and expensive certificate search. A useful Lean boundary is a soundness theorem connecting a certificate checker to the mathematical property, or a reconstructed proof attached to the computed result. [Mathlib’s implemented `linarith` reconstruction](https://github.com/leanprover-community/mathlib4/blob/master/Mathlib/Tactic/Linarith/Verification.lean) already follows the latter pattern using an untrusted unsatisfiability oracle.

A proposed engineering transfer is to package each bound with its domain, units, source identity and proof, then instantiate parent composition theorems against those exact interfaces. This still requires a justified mapping from CAD or measurements into the formal model. Hashes bind bytes without proving that mapping. Follow [Lean’s proof-validation guidance](https://lean-lang.org/doc/reference/latest/ValidatingProofs/) to audit transitive axioms and native evaluation. Kernel acceptance proves the stated proposition relative to its assumptions, leaving model adequacy, measurements and physical acceptance as separate obligations.
