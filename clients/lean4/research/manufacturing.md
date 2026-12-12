---
title: "Check GD&T, process order, coating allowance and uncertainty"
kind: insight
tags: ["lean4", "manufacturing"]
summary: "Diameter intervals alone can miss a 0.01 mm coating on each side that consumes 0.02 mm clearance. Keep units, datum sequence, standard edition and operation history. Check semantic PMI exchange separately. Model fixtures and assembly order as state transitions and prove invariants over accepted traces. A verified additive interpreter in Coq and Why3 demonstrates containment, with collision and parser correctness separate. Specify covariance and the guarded acceptance rule before interpreting inspection uncertainty."
---

# Manufacturing verification with Lean 4

## Dimensions and GD&T contracts

Start with exact dimension arithmetic and explicitly supported tolerance semantics. A proposed Lean model should carry units, feature identity, datum order, reference frames, material-condition modifiers, and the governing standard edition. Reject unsupported semantics as incomplete. NIST's existing STEP File Analyzer checks semantic PMI and recommended-practice conformance. Its documentation distinguishes machine-interpretable semantic PMI from graphical annotations. Passing this exchange check supplies evidence about the representation, while design suitability still needs engineering justification. [NIST STEP File Analyzer and Viewer](https://www.nist.gov/services-resources/software/step-file-analyzer-and-viewer)

For a worked dimensional example, assume hole diameter H lies in [10.00, 10.04] mm and shaft diameter S in [9.96, 9.99] mm. Exact interval reasoning yields 0.01 ≤ H − S ≤ 0.08 mm. Mathlib's working `linarith` tactic produces proof terms for linear arithmetic and documents examples over rationals. Use that existing mechanism for a proposed tolerance-stack theorem, expressing decimal dimensions as exact rationals. This particular manufacturing theorem has not been compiled here. [Mathlib linear arithmetic documentation](https://leanprover-community.github.io/mathlib4_docs/Mathlib/Tactic/Linarith/Frontend.html)

The counterexample is a 0.01 mm coating on each side of the shaft. Its diameter increases by 0.02 mm, changing minimum clearance to −0.01 mm. The original premises omitted a manufacturing operation. Even the corrected diameter theorem needs separate assumptions about form, alignment, temperature, and the meaning of the measured diameter before supporting assembly fit.

## Process planning and assembly order

Use finite transition systems or Petri nets for operation prerequisites, consumed material, fixtures, and shared tools. A published assembly-planning approach translates partial-order tasks into colored Petri nets and tracks particular part instances. Product decomposition and task design remain expert responsibilities. This provides an implemented planning precedent outside Lean. [Flexible assembly planning for self-organizing production](https://opus.bibliothek.uni-augsburg.de/opus4/files/117476/117476.pdf)

A proposed Lean checker can replay a Rust-generated plan against an inductively defined transition relation. Model clamp, drill, ream, inspect, and release as distinct operations. Prove that every accepted trace preserves fixture exclusivity and that release requires inspection. An accepted finite trace demonstrates reachability of its modeled goal. Proving that every execution eventually finishes requires an additional liveness argument. Tool access, withdrawal clearance, and actual inspection success need their own evidence.

## CAD/CAM and material evolution

There is a concrete research prototype for verified additive-manufacturing interpretation. Sottile and Tekriwal combine Why3 with Coq and Flocq, extracting components into OCaml. Their interpreter-step theorem preserves specified modal and physical invariants under stated preconditions. Implemented checks include nozzle containment for linear and arc moves. Collision verification was future work, and parsers and I/O remained handwritten. These are reported results in other verification systems. [Verified interpreter for additive manufacturing programs](https://mohittkr.github.io/final_paper.pdf)

Transfer that architecture to a small Lean command semantics and checker. Rust can parse files and search for candidate paths, while the proof must bind the checked representation to the actual emitted program. Explicitly model active units, coordinate systems, distance modes, and tool compensation. LinuxCNC documents these modal groups and warns that modes can persist from earlier commands. Pin the actual controller dialect. [LinuxCNC G-code semantics](https://linuxcnc.org/docs/html/gcode/overview.html)

For proposed geometric contracts, additive steps union deposited regions into the current material set. Subtractive steps remove swept cutting regions. A checker could establish modeled stock containment and preservation of forbidden regions. These set relations require verified or conservatively bounded sweeps. They leave extrusion quality, shrinkage, cutting forces, tool wear, and machine tracking as physical assumptions.

## Measurement uncertainty and acceptance

Keep tolerance limits, measurement results, and uncertainty models distinct. GUM propagation includes covariance when inputs are correlated. Rust suits numerical propagation and sampling. Lean can verify the chosen algebra and its premises without establishing calibration quality or a physical probability distribution. [JCGM 100 uncertainty propagation](https://www.bipm.org/documents/20126/2071204/JCGM_100_2008_E.pdf)

Record the decision rule alongside each inspection result. JCGM 106 explains guarded acceptance and the competing risks of false acceptance and false rejection. A proposed Lean theorem can verify acceptance-interval arithmetic. A coverage interval supplies probabilistic information and must not silently become a deterministic bound on the true dimension. The chosen guard band still needs a justified uncertainty model and risk policy. [JCGM 106 conformity assessment](https://www.bipm.org/documents/20126/2071204/JCGM_106_2012_E.pdf)
