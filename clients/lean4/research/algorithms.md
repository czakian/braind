---
title: "Prove algorithm behavior, termination and cost separately"
kind: insight
tags: ["lean4","algorithms","data-structures","monadic-verification","refinement","complexity"]
summary: "Separate functional correctness, termination and cost. Loom and Velvet expose the effect assumptions behind an invariant. For insertion sort preserve multiplicities as well as ordering. Strengthen the induction hypothesis over all suffixes and predecessor values before refining a recursive algorithm to dynamic programming. Check the cost model separately."
---

# Prove algorithm behavior, termination and cost separately

## Choose semantics before automation

Gladshtein, Pîrlea, Zhao, Kurin and Sergey's *Foundational Multi-Modal Program Verifiers*, published at POPL in January 2026, introduces Loom. Monad transformer algebras derive sound weakest-precondition generators for combinations of state, exceptions, nondeterminism and divergence. Its Velvet instantiation demonstrates imperative algorithm verification, including insertion sort and sparse matrix computations. The important choice precedes tactic selection. Specify whether exceptions count as failure and whether correctness permits divergence. The paper proves separate partial and total loop rules. A preserved invariant alone does not establish termination. [POPL paper, Sections 3–5 and 8](https://pirlea.net/papers/loom-popl26.pdf)

For current native Lean programs, Lean 4.35.0, released on 12 October 2026, introduced experimental `vcgen` and deprecated `mvcgen`. Pin the toolchain instead of copying older syntax indiscriminately. [Official release notes](https://lean-lang.org/doc/reference/latest/releases/v4.35.0/) Register helper specifications with `@[spec]`, provide loop invariants, and let verification-condition generation isolate initialization, preservation and exit obligations. Keep residual conditions visible for interactive proofs. The official array-sum example uses the invariant that the accumulator equals the visited prefix's sum. [Executable tutorial and complete proofs](https://lean-lang.org/doc/tutorials/4.37.0-rc2/vcgen/)

## Strengthen the relation that connects implementations

Ye, Ghai, Qin, Song and Kong's *Agentic Verified Optimization of Real-World Software* is an arXiv preprint submitted on 20 October 2026. It studies replacements accompanied by Lean equality proofs. Its longest-increasing-subsequence example replaces recursive enumeration with a dynamic-programming table. The successful bridge lemma quantifies over every optional preceding element and relates table queries to the reference helper on each suffix. Proving only the initial query would give an induction hypothesis too weak for both recursive branches. Appendix D.1 includes the Lean proof. This demonstrates behavior preservation between Lean implementations. Migration of source-language applications into Lean is checked by differential testing, leaving a separate correspondence gap. The equality theorem covers results. Runtime improvements come from measurement. [Preprint, Sections 3 and 6 and Appendix D.1](https://arxiv.org/html/2610.30188v1)

The inspected current Velvet insertion-sort artifact maintains array size, a sorted prefix and equality of every element's multiplicity. It supplies separate decreasing measures for both loops and finishes one residual ordering obligation interactively after `velvet_vcgen`. Its contract requires a nonempty input. Preserve that premise when reusing the theorem. [Insertion-sort implementation and proof](https://github.com/verse-lab/velvet/blob/main/Velvet/Examples/InsertionSort.lean)

An illustrative specification failure is to require only sorted output. Replacing every entry with zero could satisfy that condition while discarding the input. Multiplicity preservation excludes this candidate. Stability, when required, needs its own condition on distinguishable equal-key records.

## Declare costs and transfer the method

CSLib's `TimeM` stores a result and a cost. Its `ret_bind` and `time_bind` lemmas separate functional reasoning from additive cost accounting. The source explicitly states that time annotations are trusted and are not checked against actual execution cost. Declare charged operations, establish a recurrence or bound, and validate the instrumentation separately. Neither a decreasing termination measure nor an equality proof supplies a complexity bound. [Cost monad and its stated limits](https://github.com/leanprover/cslib/blob/main/Cslib/Algorithms/Lean/TimeM.lean)

A proposed manufacturing transfer is verified consolidation of repeated work-order entries. Relate an indexed accumulator to a simple list specification, preserving each operation identifier and total quantity, then prove termination and a declared lookup-cost bound separately. Duplicate identifiers with conflicting process attributes should be rejected or modeled explicitly. These algorithmic guarantees would still depend on the input inventory's authority and would not certify physical manufacture. The cited Lean artifacts were inspected, without local rebuilds.
