---
title: "Prove the intended statement and audit its axioms"
kind: insight
tags: ["lean4", "techniques"]
summary: "Pin dependencies, split the contract into named lemmas and check the domain is inhabited. Try exact?, apply?, rw?, simp? and Loogle before writing new automation. Use omega for linear integer reasoning, ring for polynomial identities and linarith for linear order reasoning. Inspect intermediate goals via a development server. Replay against a separately reviewed statement and trusted definitions, check transitive axioms and reject sorry or unjustified native evaluation. For untrusted submissions use a supported isolated Lake comparator workflow. An editor success or a clean log alone leaves statement substitution unchecked."
---

# Lean 4 proof engineering techniques

## Develop explicit contracts and small proofs

Pin the Lean toolchain and Mathlib revision. Write the intended domains, quantifiers and assumptions before proof search. Inspect the goal after each change. Use `intro` for assumptions, `constructor` for conjunctions, `cases` for alternatives, and induction for recursive structure. Name intermediate claims with `have` and organize calculations with `calc`. Tactics construct proof terms, allowing incremental development from smaller obligations. [Theorem Proving in Lean 4 tactics chapter](https://lean-lang.org/theorem_proving_in_lean4/Tactics/)

Choose automation that matches the mathematical fragment. Use `rw` for selected equalities, `simp` for normalization, `ring` for commutative polynomial identities, and `linarith` for linear arithmetic. Mathlib's tutorial contains working examples combining an explicitly established nonnegative square with `ring` and `linarith`. This demonstrates how a useful intermediate fact enables automation. [Mathematics in Lean worked calculations](https://leanprover-community.github.io/mathematics_in_lean/C02_Basics.html)

The following example widens a rational interval. Lean 4.36.0 checked it with the Mathlib modules in the installed Aeneas environment. Its axiom report listed `propext`, `Classical.choice` and `Quot.sound`.

```lean
import Mathlib.Algebra.Order.Field.Rat
import Mathlib.Tactic.Linarith

theorem widen_interval (lo x hi e : ℚ)
    (hx : lo ≤ x ∧ x ≤ hi) (he : 0 ≤ e) :
    lo - e ≤ x ∧ x ≤ hi + e := by
  constructor
  · linarith [hx.1]
  · linarith [hx.2]
```

`constructor` creates two inequalities. Each follows from one interval bound and the nonnegative allowance. Removing `he` makes the claim false when `lo = x = hi = 0` and `e = -1`. Contradictory assumptions can also make requirements vacuously provable. Review assumptions as obligations attached to the intended use.

## Discover and preserve reusable arguments

Try `exact?` for an imported theorem that closes the current goal, `apply?` for one that leaves subgoals, and `rw?` for a useful rewrite. Search names in Mathlib documentation, types and subexpressions with Loogle, and informal descriptions with semantic search. Read candidate types and side conditions before use. Failure of `exact?` does not establish library absence because equivalent facts may have different shapes. Use `simp?` and `aesop?` to obtain explicit suggestions when maintainability warrants preserving the discovered argument. [Lean community theorem discovery guide](https://leanprover-community.github.io/blog/posts/searching-for-theorems-in-mathlib/)

Adopt a small dependency graph of named lemmas with stable interfaces. The ongoing FLT project uses self-contained chapters and bottom-up miniprojects with concrete goals, including completed local projects. Its blueprint also openly records substantial assumed results and unfinished material. This is a working organizational example, without establishing completion of the overall theorem. [FLT blueprint structure and status](https://imperialcollegelondon.github.io/FLT/blueprint/sect0001.html)

## Ground agent steps in Lean feedback

Have an agent propose one bounded step, execute it, inspect returned goals and errors, and retain successful states. Pantograph provides a working Lean REPL with `goal.start`, `goal.tactic` and environment inspection. Its documented addition example deliberately tries a failing tactic before a successful rewrite. A Rust orchestrator could drive this protocol and retain transcripts, hashes and timeouts. That Rust integration is a proposed transfer. REPL success remains development feedback until the complete artifact passes validation. [Pantograph executable protocol and example](https://github.com/leanprover/Pantograph/blob/dev/doc/repl.md)

## Check proof validity and statement meaning separately

For reviewed development, require successful builds without unresolved warnings and inspect `#print axioms` for the target's transitive dependencies. Reject `sorryAx` and review every extra axiom against policy. Native evaluation requires explicit trust decisions. `lean4checker --fresh` replays stored declarations through Lean's kernel but trusts their serialized structure. Neither check establishes that a formal statement captures the intended requirement. [Lean proof validation guidance](https://lean-lang.org/doc/reference/latest/ValidatingProofs/)

For unreviewed agent output, prepare a trusted challenge containing the required statements and definitions. On a supporting toolchain, run `lake comparator --paranoid --config=challenge.json --json` from a clean solution workspace. It compares statements and referenced definitions, checks allowed axioms, and requires all configured kernels to accept. Follow the documented trusted configuration, clean-state, Linux sandbox and unprivileged-execution requirements. `lake check` provides replay and axiom checks without challenge comparison. Remaining assumptions include the reviewed challenge meaning, checker correctness and isolation. [Lake challenge checking commands and requirements](https://lean-lang.org/doc/reference/latest/Build-Tools-and-Distribution/Lake/)

Engineering transfer requires separately justified units, input measurements and model assumptions. Use Rust for ingestion, computation and artifact management. Lean proves the selected mathematical contract, while physical tests provide evidence about whether that contract describes the built object.
