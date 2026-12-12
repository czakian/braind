---
title: "Concurrent and replicated state verification in Lean"
kind: insight
tags: ["lean4","concurrency","distributed-systems","linearizability","refinement"]
summary: "Convergence can still lose edits. A branch counter at two splits to four and five. With disjoint increments the answer is seven, while max returns five. Choose a consistency condition before induction, distinguish an unreachable counterexample to induction from a bad execution, and audit whether Veil or Sal reconstructed each SMT result."
---

# Concurrent and replicated state verification in Lean

## Choose the correctness condition

Agreement, convergence, progress and linearizability require different theorems. Replication-aware linearizability relates each replica state to a sequential explanation of the updates it has received, with ordering constraints reflecting causality and conflict policy. It does not establish an ordinary globally ordered object respecting real-time operations. [Neem, published at OOPSLA1 in April 2025](https://kartiknagar.github.io/publication/oopsla25/oopsla25.pdf), supplies a sound but incomplete bottom-up linearization method for mergeable replicated data types and state-based CRDTs, implemented in F*. Its algebraic obligations go beyond commutativity, associativity and idempotence.

A replicated counter illustrates the distinction. An increment-only counter has common ancestor two and branch states four and five. Ancestor-aware merge gives seven. Merging these scalar states with maximum gives five, losing increments despite convergence. Preserve the update history and the intended sequential behavior before proving merge laws.

## What the Lean demonstrations establish

[Veil, CAV 2025, published online 23 July 2025](https://link.springer.com/chapter/10.1007/978-3-031-98682-6_2), embeds transition systems in Lean and proves its verification-condition generation sound relative to the language semantics for actions without failing assertions. The paper evaluates safety verification on sixteen protocol specifications, including Paxos variants. Its published configuration turns SMT proof reconstruction off by default. Consequently, a successful solver query in those experiments should not be reported as a kernel-reconstructed protocol proof. Interactive Lean proofs and reconstructed obligations have a different trust boundary.

The current [Veil FloodSet Lean tutorial](https://github.com/verse-lab/veil/blob/main/Examples/Tutorial/FloodSet.lean) contains an actual interactive proof of agreement preservation. It assumes synchronous rounds, reliable delivery within a round and bounded fail-stop crashes. Its counterexample-to-induction workflow also teaches an essential distinction. A candidate invariant may admit an unreachable pre-state that leads to a violation. Such a counterexample disproves inductiveness, while a reachable failing trace disproves the claimed system property. Finite-instance checking alone establishes neither a parameterized proof nor progress.

[Sal’s 28 March 2026 preprint](https://arxiv.org/html/2603.27202v1) transfers Neem-style obligations into Lean. It reports 215 verification conditions discharged by reconstructed `dsimp` and `grind`, 87 through unreconstructed `lean-blaster`, and nine through interactive proving. The suite includes a deliberately buggy enable-wins flag whose merge can resurrect an enable after subsequent disables. These categories must remain separate when reporting assurance. Its [public Lean repository](https://github.com/fplaunchpad/sal) has since changed substantially and explicitly leaves a cross-datatype semantic audit open. Current sources are not a frozen reproduction of the preprint experiments.

## Transfer the procedure with explicit limits

Freeze the initial states, permitted transitions, query semantics, conflict policy, failure assumptions and progress assumptions. Check that substantive executions exist. Search small instances and decidable obligations for counterexamples, then prove initialization and preservation of the strengthened invariant. For representation changes, additionally prove that concrete operations preserve an abstraction relation and yield the required observable histories. Pin the artifact revision and inspect the final theorem and its transitive axioms. A timeout or unsuccessful random search leaves the obligation unresolved.

A proposed engineering transfer treats independently edited assembly configurations as replicated state. Converging to one revision does not establish shared clearance or load invariants. Retain edit identities and prove that the selected merge preserves the parent contract. Rust can collect traces and provenance efficiently, while Lean checks the mathematical obligations. Relating those traces to the actual implementation, weak-memory behavior or physical assembly remains separate work. No artifact was built or replayed during this research.
