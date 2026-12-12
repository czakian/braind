---
title: "Verify bit-precise algorithms and digital circuit behavior"
kind: insight
tags: ["lean4","digital-logic","bitvectors","hardware","equivalence"]
summary: "Widen before summing unsigned bytes to compute an average. Fix widths and observable traces. Audit whether the circuit, SAT and algebraic certificates describe the same relation. A pipeline delay can preserve transaction behavior while breaking cycle equivalence. Distinguish kernel validation, native evaluation and hardware translation."
---

# Verify bit-precise algorithms and digital circuit behavior

## Fix the arithmetic semantics

For combinational equivalence, state that two functions produce identical outputs for every permitted input. Fix operand widths, signedness, truncation, extension and overflow before proving. Lean's `bv_decide` supports fixed-width `BitVec` and `Bool` formulas, returns counterexamples and can cache LRAT proofs with `bv_decide?`. Unknown definitions can become unconstrained variables, so inspect the actual normalized obligation. The documentation includes code-generator correctness in its trust boundary. [Lean tactic documentation](https://lean-lang.org/doc/reference/latest/Tactic-Proofs/Tactic-Reference/#bv_decide)

An illustrative counterexample is unsigned averaging. With 8-bit addition, `(255 + 255) >> 1` produces 127 after overflow. Extending both operands to 9 bits before adding produces 255. Equality over mathematical integers would miss the implementation defect. A proposed engineering transfer is to prove a datapath optimization against a separately specified widened arithmetic function, including its final output conversion. A proof for one fixed width does not establish every parameterized width.

## Connect every certificate to its meaning

The inspected Lean 4.36.0 artifact defines `verifyCert`, proves `verifyCert_correct`, and then proves `unsat_of_verifyBVExpr_eq_true`. The chain connects LRAT checking, CNF translation and bitblasting to the original reflected bitvector expression. This is executable upstream proof infrastructure, inspected here without replaying it. [Pinned Lean reflection artifact](https://github.com/leanprover/lean4/blob/v4.36.0/src/Std/Tactic/BVDecide/Reflect.lean)

Kaufmann and Saccomani's 27 November 2026 preprint extends this discipline to multiplier circuits. It composes PAC algebraic certificates and LRAT refutations into a theorem about parsed AIGER input. The authors report certification of 192 AOKI multipliers with 64-bit operands, each checked in under seven minutes. Separate valid certificates are insufficient if the SAT formula proves a different fact from the algebraic certificate's assumed relation. Their implementation checks those interfaces. Its `native_decide` evaluation additionally trusts Lean's compiler and runtime, while operand layout remains part of the trusted specification. [Composed circuit certificates, implementation and limitations](https://arxiv.org/html/2611.37210v1)

## Specify equivalence across clock cycles

Sequential equivalence requires related initial states and corresponding observable traces. An extra pipeline register preserves a combinational function but changes cycle-aligned outputs. Transaction-level refinement can permit that latency only when the observation protocol allows it. State reset assumptions, legal input sequences, output observation points and any required progress guarantee explicitly.

LeanHardware's 4 December 2026 preprint formalizes this distinction with a state relation, initialization and inductive preservation across aligned executions. It reports complete refinement proofs for 260 of 329 designs against cycle-level specifications and 303 against transaction-level specifications. Verilog-to-Lean translation is validated through round-trip sequential equivalence using Cadence Jasper SEC, a separate external check. Its benchmark designer-feedback oracle can consult hidden reference RTL, which limits conclusions about autonomous intent recovery. These are reported research results rather than independently reproduced results here. [LeanHardware methodology and evaluation](https://arxiv.org/html/2612.05355v2)

For a proposed transfer, retain small combinational lemmas inside an inductive proof of an optimized hardware state machine. Keep Rust responsible for extraction and orchestration, and preserve evidence tying exported semantics to the selected RTL. These sources do not establish place-and-route correctness, timing closure or a programmed FPGA bitstream. Those require separate obligations. No firmware or implementation changes accompany this guide.
