---
title: "Certify a continuous robot trajectory beyond samples"
kind: insight
tags: ["lean4", "robotics"]
summary: "Both endpoints of a straight path can clear while its midpoint collides. Bind transforms to frames and orientation, bound the actual geometry by proxies, cover the entire time domain and check strict separation per cell. Alternatively reconstruct polynomial positivity certificates over the exact path reparameterization. Sum-of-squares search failure is inconclusive. Review CPSLib differential invariant examples for the evolution domain and finite body assumptions. LEAP’s sampled and optional proof claims do not establish tracking or continuous separation."
---

# Robotics verification with Lean 4

Sources inspected on 12 December 2026. Upstream proof sources were read, but their builds were not reproduced.

## Kinematic contracts before motion claims

Represent a rigid transform by a rotation and translation, then specify which frame each transform maps from and to. Lean already has `Matrix.specialOrthogonalGroup`, including orthogonality and determinant-one membership characterizations. These are usable foundations for proving that composed transforms preserve the rotation contract. A serial-chain model, frame indexing and its correspondence to imported robot geometry remain engineering work. Start with one revolute joint and one prismatic joint, prove composition and inverse laws, then prove the chosen forward-kinematics convention. [Mathlib orthogonal and special orthogonal groups](https://leanprover-community.github.io/mathlib4_docs/Mathlib/LinearAlgebra/UnitaryGroup.html).

For a substantial reference formalization, Affeldt and Cohen developed rotations, quaternions, homogeneous rigid transformations and screw motions in Coq. Their 2016 paper explicitly leaves serial open chains and numerical computation correctness for further work. Transfer its decomposition and lemma statements into Lean after checking conventions. Its Coq theorems are not Lean dependencies or a robot clearance proof. [Formal Foundations for Rigid Body Transformation](https://staff.aist.go.jp/reynald.affeldt/documents/robot_jssst2016.pdf).

## Continuous clearance certificates

A worked target for a first Lean theorem uses two planar disks of radius `1/4`. Fix one center at the origin and move the other along `p(t) = (2t − 1, 1)` for `0 ≤ t ≤ 1`. Squared center distance is `(2t − 1)^2 + 1 ≥ 1`, exceeding the squared combined radius `1/4`. This gives separation throughout the interval. This is a proposed introductory formalization, with exact real arithmetic and a simple polynomial inequality.

The counterexample changes the path to `(2t − 1, 0)`. Both endpoints are clear, but the centers coincide at `t = 1/2`. Increasing an arbitrary sample count does not supply a theorem about every intermediate time.

For articulated robots, Amice, Werner and Tedrake provide a research implementation that searches for time-varying polynomial separating hyperplanes and sums-of-squares positivity certificates. Their method covers piecewise-polynomial paths in an algebraic reparameterization of configuration space. Failure to find a certificate is inconclusive. Preserve the exact path mapping when changing coordinates. [Certifying Bimanual RRT Motion Plans in a Second](https://groups.csail.mit.edu/robotics-center/public_papers/Amice23.pdf).

A proposed Lean transfer would check polynomial identities and positivity witnesses independently using exact coefficients. Alternatively, prove a distance-change bound for each trajectory cell and combine it with a checked sample margin and complete cell coverage. Neither checker was established as an available Lean robotics package by this investigation. Rust suits candidate planning, subdivision and certificate serialization.

## Hybrid motion and stopping invariants

CPSLib, formerly dLean, supplies Lean trajectory semantics and differential cut, weakening and invariant rules. Inspect `evolve` and its evolution domain before translating a controller. Putting the desired safety property into the domain restricts permitted trajectories and may assume the behavior that needed proving. [CPSLib ODE semantics and proof rules](https://github.com/ogmutlu/cpslib/blob/4aa422e0ef267707d3e570ccdae768e567b468fd/CPSLib/Core/ODE.lean).

Its vector-braking example has complete proof bodies for `vector_braking_safe`. A point vehicle chooses a unit direction, follows `x′ = v d`, `v′ = −B` while `v ≥ 0`, and can repeat any finite number of times. Positive braking strength and initial stopping distance strictly below distance to the origin imply every returned position avoids the origin. This is an inspected Lean artifact. Finite body size, reaction delay and actuator errors require additional modeling. [Vector braking proof](https://github.com/ogmutlu/cpslib/blob/4aa422e0ef267707d3e570ccdae768e567b468fd/CPSLib/Examples/VectorBraking/Proof.lean).

KeYmaera X offers an established alternative for differential dynamic logic, with a small axiomatic core and hybrid-system case studies. Its proofs remain in that prover unless a separate Lean reconstruction is supplied. [KeYmaera X architecture and case studies](https://www.keymaerax.org/).

## Bind certificates to engineering evidence

LEAP is a recent Lean-based robotics preprint. Its verification levels include an optional kernel theorem. The paper expressly excludes guarantees about tracking, truth of scene beliefs and behavior between checked points. Treat its feasible-family architecture as a useful research example with those limits. [LEAP verification contract](https://arxiv.org/html/2611.36564v1#S3.SS4).

For an engineering application, bind each proof to geometry, frames, units, trajectory, margins and assumptions. Prove that collision proxies contain the actual parts. Include tolerance and deflection envelopes. Use Rust and CAD tools to generate candidates and evidence, then check explicit mathematical obligations in Lean. Pin dependencies, reproduce builds and inspect theorem axioms before adoption. Physical measurements and model adequacy remain separate evidence obligations.
