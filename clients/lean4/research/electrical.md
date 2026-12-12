---
title: "Verify circuit paths, switching states and electrical budgets"
kind: insight
tags: ["lean4", "electrical"]
summary: "An existential path check misses bypasses. Verify every relevant source-to-load path by disconnection under the specified switching mode. Preserve pin-to-footprint correspondence. Sum all simultaneous bounds including housekeeping and justify exclusivity over reachable states before reducing the total. Separate analog open circuits from totalized division at zero. Inspect the axioms of bit-vector and native evaluation proofs. Connectivity and arithmetic proofs still need actual component and transient evidence."
---

# Electrical verification with Lean 4

## Preserve the circuit being checked

Start with a precise claim about a frozen input. KiCad's intermediate netlist records component references, pin identities and net membership. It can supply a finite connectivity model, although schematic connectivity alone does not establish routed copper or manufactured continuity. [KiCad intermediate netlist documentation](https://docs.kicad.org/9.0/en/eeschema/eeschema.html)

A proposed Lean transfer is to represent pins and nets as finite types, then check required joins, forbidden aliases and component paths. Model conducting paths separately for each switching mode, including direction where the component contract requires it. Preserve symbol-to-footprint pin mappings and explicitly account for unused pins. A Rust parser can prepare this data, but its translation remains trusted unless Lean checks its correspondence to the input bytes.

For a protection component, require that every modeled source-to-load path passes through it. A worked counterexample is a limiter with a parallel bypass wire. A checker asking whether *some* path contains the limiter passes incorrectly. Removing the limiter from the graph must disconnect the source and load. This proposed graph contract checks topology under the declared component model, without establishing a current limit.

## Prove budgets from explicit bounds

Use exact rational quantities with declared units for static budgets. Mathlib's `linarith` searches for arithmetic certificates using an untrusted oracle, then constructs a proof term. Its `nlinarith` variant handles some nonlinear goals. These are existing Lean facilities, rather than an electrical analysis package. [Mathlib arithmetic certificate implementation](https://leanprover-community.github.io/mathlib4_docs/Mathlib/Tactic/Linarith/Frontend.html)

For a hypothetical example, assume nonnegative branch currents bounded by 20 mA and 30 mA, plus a 10 mA housekeeping bound. Summing proves total current at most 60 mA. A claimed 50 mA maximum has the counterexample 20 + 30 + 10. If branches are mutually exclusive, prove that restriction from the switching model before reducing the budget. Startup and fault modes need their own bounds.

Further proposed transfers include supply-drop inequalities and analog-to-digital interface contracts. Check minimum guaranteed output-high voltage against the receiver's high threshold, and maximum output-low against its low threshold, under compatible load, supply and temperature assumptions. Missing datasheet guarantees remain missing premises. Nominal values cannot silently become worst-case bounds.

## Boolean behavior and switching invariants

Lean's upstream `bv_decide` handles fixed-width `BitVec` and `Bool` goals, checks SAT evidence and reports counterexamples. Unknown definitions may become unconstrained variables. The documentation explicitly includes code-generator correctness in its trust boundary, so record the Lean version and inspect theorem axioms. [Lean SAT integration and trust notes](https://lean-lang.org/doc/reference/latest/Tactic-Proofs/Tactic-Reference/#bv_decide)

Use it for finite decoder truth tables, enable combinations or arithmetic identities. For persistent switching behavior, define an initial state and transition relation, then prove the invariant initially and after every permitted transition. A property of one combinational snapshot does not establish a property of every reachable state. Physical propagation delay, contact bounce and metastability require additional models and evidence.

Published Lean multiplier verification composes algebraic and LRAT certificates into a theorem about parsed AIGER input. The reusable technique is to connect every certificate's assumptions to the same circuit and specification. That implementation uses `native_decide`, which additionally trusts compiled evaluation. It is specialized circuit research, not general PCB verification. [SAT and algebraic circuit certification](https://arxiv.org/html/2611.37210v1)

## Analog models and practical boundaries

A recent Lean paper reports an ideal unloaded RC filter formalization. It separates finite impedance from an open circuit, avoiding the erroneous interpretation of a zero-frequency capacitor through Lean's totalized division. Its circuit topology is a two-element series structure. Proof bodies are omitted from the paper, which describes source release as future work, so this is a reported implementation rather than an independently checked reusable artifact here. [Lean RC circuit formalization and limitations](https://arxiv.org/html/2611.31159v1)

FASiM demonstrates Laplace-based analysis of linear analog Simulink models in HOL Light. Its decomposition into component equations and transfer-function obligations can guide a Lean development, but its theorems do not automatically transfer between provers. [FASiM primary publication](https://arxiv.org/abs/2001.06702)

Keep extraction, large numerical exploration and simulation in Rust and established engineering tools. Use Lean for reusable mathematical obligations and checked evidence. Correlation with the physical circuit still requires measured or otherwise justified model assumptions. This guide reports source inspection only, with no local builds or hardware validation.
