---
title: "Certify finite element results and state continuum assumptions"
kind: insight
tags: ["lean4", "mechanics"]
summary: "A small residual can coexist with a displacement error of 1000 for an ill-conditioned system. Require a justified inverse norm or coercivity bound, then account for discretization and model error. Stabileo’s Lean checkFEM3DP2WithInstance_sound binds a rational certificate to an independent instance. Its continuum conclusion depends on supplied ContinuumElasticityModel3DP2 fields, geometric realization and weak solution assumptions. Treat it as inspected research. A heat-flux transfer needs its own theorem. Distinguish kernel reduction from native numerical execution."
---

# Mechanics and numerical certificates

## Specify the mechanical claim

Start with a named quantity, admissible load cases, units, boundary conditions and material domain. Distinguish displacement, compliance energy, averaged stress and pointwise maximum stress. Record temperature, print orientation or anisotropy when they affect the constitutive law. A proof about a positive definite elastic tensor does not establish that measured material properties satisfy it.

Mathlib already supplies `IsCoercive.continuousLinearEquivOfBilin`, a noncomputable Lax–Milgram equivalence for bounded coercive bilinear forms on real Hilbert spaces. This is reusable mathematical infrastructure for linear elasticity and steady conduction. The application must still establish its function space, coercivity and loads. Removing rigid body modes and showing compatible loading are explicit obligations. Existence of the equivalence supplies no executable FEA solver. [Mathlib Lax–Milgram declarations](https://leanprover-community.github.io/mathlib4_docs/Mathlib/Analysis/InnerProductSpace/LaxMilgram.html)

## Reuse an inspected continuum certificate design

Stabileo publishes a concrete Lean 4 research implementation for quadratic tetrahedral elasticity. Its checker verifies exact rational compliance factorization, element geometry, boundary conditions, divergence equilibrium, face traction continuity and outward rounded energy enclosures. `checkFEM3DP2WithInstance_sound` also binds the certificate to an independently supplied problem instance. Preserve that binding when adapting the design so a solver cannot certify a different load or restraint. [Hybrid verifier source](https://github.com/lambdaclass/stabileo/blob/aa0b542a1f5b7d99590bff4fdbc75fed7d4a8b4f/lean/ContinuumFEM/HybridVerifier3D.lean)

The continuum conclusion remains conditional. `ContinuumElasticityModel3DP2` requires an ambient compliance space, an isometric embedding, a true stress and weak solution and energy identities. Acceptance does not construct this entire physical PDE interpretation. Establishing the nonoverlapping polyhedral realization and Sobolev/Korn connection remains outside this checker. [Exact continuum model assumptions](https://github.com/lambdaclass/stabileo/blob/aa0b542a1f5b7d99590bff4fdbc75fed7d4a8b4f/lean/ContinuumFEM/Tet3DP2.lean)

The authors label this an unreviewed preprint and report committed positive and tampered certificate replays. These are upstream reports, not checks executed for this guide. Compiled CLI execution additionally trusts the compiler, runtime, GMP and JSON parser. Treat the implementation as an inspectable research starting point with stated hypotheses. [Preprint status and verification limits](https://stabileo.com/en/research/papers/prager-synge-3d/)

## Work a finite certificate and its counterexample

For a dimensionless two degree of freedom model, take `K = [[2,-1],[-1,2]]`, `f = (1,0)` and candidate `v = (67/100,33/100)`. Exact arithmetic gives `r = f-Kv = (-1/100,1/100)`. The inverse is `[[2,1],[1,2]]/3`, whose induced infinity norm is one. Therefore the exact solution satisfies `‖u-v‖∞ ≤ 1/100`. In fact `u = (2/3,1/3)` and the error is `1/300`. This is a worked mathematical example, not a locally compiled Lean artifact.

A residual alone fails. With `K = diag(1,10^-12)`, `f = (0,10^-9)` and `v = 0`, the residual norm is `10^-9` while the displacement error is `1000`. A checker needs a justified inverse or coercivity bound. Even a zero algebraic residual leaves continuum discretization error and model error unresolved.

## Transfer carefully to materials and heat

Use Rust for solver orchestration, mesh export, rational certificate generation and provenance. Keep candidate generation untrusted and prove the checker’s connection to the claimed bound. Preserve separate obligations for geometry, quadrature, discretization, algebraic error and constitutive assumptions.

A proposed thermal transfer is an equilibrated heat flux certificate for steady diffusion. Transient heat and coupled thermoelasticity additionally need time discretization, interface energy and stability arguments. These transfers are not delivered by the inspected elasticity checker. For bounded material functions or thermal expressions, LeanCert provides checked interval and integration machinery. Its default native mode trusts compiler/runtime, while `leancert (trust := kernel)` requests kernel reduction without fallback. [LeanCert supported claims and trust modes](https://github.com/alerad/leancert#what-is-actually-verified)

Keep numerical verification distinct from physical validation and require an error bound for the actual quantity of interest. [NASA verification assessment](https://www.grc.nasa.gov/www/wind/valid/tutorial/verassess.html) A broader precedent covering PDE convergence and numerical program execution exists for a one dimensional wave equation in Coq and C. It is not a Lean elasticity implementation. [Boldo and colleagues’ end to end numerical proof](https://arxiv.org/abs/1212.6641)
