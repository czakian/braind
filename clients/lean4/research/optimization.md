---
title: "Verify optimization transformations and exact primal-dual certificates"
kind: insight
tags: ["lean4","optimization","convexity","lp-duality","certificates","research"]
summary: "Separate proved reductions from numerical optimization. A feasible point bounds cost from above and nonnegative combinations of constraints bound it below. Matching bounds certify a minimum. Recheck rationalization exactly, preserve integer and sign conditions, and distinguish CvxLean canonization from the solver answer."
---

# Verify optimization transformations and exact primal-dual certificates

## Prove the model transformation

Bentkamp, Fernández Mir and Avigad's *Verified reductions for optimization*, published at TACAS 2023, represents an optimization problem by its domain, objective and feasibility predicate. A reduction maps solutions of a transformed problem back to solutions of the original. CvxLean implements proof-producing disciplined convex programming canonization. The paper explicitly leaves floating-point translation and numerical solver correctness outside that guarantee. [TACAS paper, Sections 2 and 7](https://arxiv.org/pdf/2301.09347)

The CICM 2024 paper *Transforming Optimization Problems into Disciplined Convex Programming Form* adds e-graph search for useful rewrites and replays their explanations as Lean proofs. Rewrite side conditions, including denominator positivity, must be discharged during replay. Search can remain untrusted. [Accepted manuscript, Sections 3.5–3.6](https://homepages.inf.ed.ac.uk/pbj/papers/cicm24.pdf)

The inspected public `solve` implementation obtains a canonization equivalence, then stores the external solver's floating-point status, solution and value. Those stored numbers do not constitute feasibility or optimality proofs. Reuse the transformation machinery and add an independent result certificate. [Current CvxLean solver boundary](https://github.com/verified-optimization/CvxLean/blob/main/CvxLean/Command/Solve.lean)

## Check exact witnesses after numerical search

Dvorak and Kolmogorov's *Duality theory in linear optimization and its extensions* appears in *Annals of Formalized Mathematics* 2, 2026, with arXiv version 3 dated 6 March 2026. It formalizes Farkas alternatives and strong LP duality in Lean 4. Its extended-infinity results require explicit validity conditions, and its counterexamples show why these cannot be dropped. The noncomputable optimum definition is mathematical infrastructure, not a numerical algorithm. [Paper and formal declarations](https://arxiv.org/pdf/2409.08119)

For a proposed continuous resource-allocation transfer, minimize `2x+3y` subject to `x+y ≥ 4`, `x+2y ≥ 6` and nonnegative variables. The feasible point `(2,2)` costs `10`. Adding the two inequalities with nonnegative multipliers `(1,1)` proves every feasible point costs at least `10`. Thus matching primal and dual witnesses establish global optimality using exact arithmetic. Weak duality suffices to check this certificate. [Implemented Lean weak-duality theorem](https://github.com/madvorak/duality/blob/29c8ce3691f416f711a11f29a96788d6dbd0ddb2/Duality/LinearProgrammingB.lean)

Similarly, adding `x ≥ 2` and `-x ≥ -1` gives `0 ≥ 1`, an exact infeasibility certificate. An engineering adapter should bind every coefficient, bound and variable interpretation to the original input. These examples are worked mathematical transfers, not compiled local proofs.

## Repair certificates without weakening the claim

Szeider's CP 2026 paper constructs VIPR certificates from black-box solver answers through continued-fraction rationalization, exact linear combinations and coefficient repair using explicit variable bounds. Its VORC implementation is Rust. VIPR replay is a separate exact checker, not a demonstrated Lean proof of this pipeline. A useful proposed integration keeps VORC-style search outside Lean and proves a small certificate checker's soundness inside Lean. [Conference paper, Sections 4–5](https://drops.dagstuhl.de/storage/00lipics/lipics-vol379-cp2026/html/LIPIcs.CP.2026.52/LIPIcs.CP.2026.52.html)

Failure cases define the boundary. Rounding dual multipliers can invalidate the coefficient identity, so recheck the entire bound exactly. Relaxing integer `x ≥ 1/2` to real arithmetic gives optimum `1/2`, whereas the integer optimum is `1`. Changing objectives can also reverse minimizers. On `[-2,-1]`, minimizing `x` selects `-2`, while minimizing `x²` selects `-1`. Prove the domain and monotonicity needed by each transformation, then audit the resulting theorem and axioms. No builds or certificate replays were executed for this guide.
