---
title: "Connect a proved Rust resource check to graph optimization and planning"
kind: insight
tags: ["lean4","rust","aeneas","graphs","planning","scheduling","proof-transfer"]
summary: "Aeneas extracted fits from Rust. Lean proved the total result for all u32 inputs and composed it with a shortest route certificate to decide whether any modeled continuation is affordable. Reverse the local inequality to bound schedule length. Retain resource history when merging states and test an exact-capacity mutation."
---

# A software proof from a planning question

## Which history matters?

A robot reaches pickup after spending either one or four energy units. Delivery costs another two. With capacity five the first arrival can finish and the second cannot. The same state-loss error appears when two manufacturing sequences leave different amounts of material or a scheduler forgets elapsed time. The example draws on the minimum-cost pruning question in [Yin et al., May 2026, Section VI](https://arxiv.org/html/2605.05797v1#S6). The formalization is a small deterministic graph with no refueling. It does not model their general stochastic planner.

[Routes.lean](../transfer/Routes.lean) defines walks indexed by endpoints and cost. `Mission.best` proves the optimum is three. `Mission.needResource` proves no predicate of location alone can correctly decide whether the next step fits for both histories. The universal statement quantifies over feasible arrivals. For a different question, whether *some* arrival can finish, keeping only the cheapest prefix may suffice under appropriate dominance assumptions.

## Decide on an actual Rust implementation

[budget.rs](../transfer/budget.rs) tests the three unsigned inputs against a reference sum widened to 64 bits. The core first rejects an already exceeded capacity, then compares the next cost to the remaining capacity. Adding two arbitrary 32-bit costs directly could overflow. Checking only a saturating subtraction would incorrectly accept an already overspent state with zero next cost.

[BudgetProof.lean](../transfer/BudgetProof.lean) imports the generated Aeneas definition. `fits_spec` establishes a total postcondition on all three U32s. The returned Boolean is true exactly when the unbounded mathematical sum fits. The proof discharges the subtraction precondition in the guarded branch. Replacing the inclusive comparison with a strict one broke the proof. Equality is a concrete witness to the difference.

## Use a second field to strengthen the claim

A potential gives a lower bound if every edge from u to v of weight w satisfies `p(v) ≤ p(u) + w`. Supply an actual route whose cost attains the bound. Induction on any competing walk then proves optimality. This draws on [certifying graph algorithms](https://arxiv.org/html/1301.7462v1). Reverse the inequality for a different use. If every operation finishes before its successor starts, a chain's total duration bounds completion time from below. Both inequalities are proved separately in the example.

`affordableRoute` composes the extracted Rust theorem with any certificate of a representable optimal cost. Given that premise it decides whether **there exists** a walk within the remaining capacity. The graph must include every relevant transition, and the cost model assumes additive nonnegative integral costs. Without a witness, use `unreachable` with a closed set or leave the result unresolved. A graph importer, real measurements, a search implementation and the compiler chain remain outside these theorems. See the [replay instructions](../transfer/README.md).
