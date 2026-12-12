---
title: "Prove when a change of physical units preserves an engineering decision"
kind: insight
tags: ["lean4","mathematical-physics","dimensional-analysis","metrology","conversion","invariance"]
summary: "Model dimensions, numerical values and conversion factors separately. For a proposed change of units, prove an invariance or covariance law for the actual decision. Distinguish a shared scale that cancels from a conversion on just one side of a threshold. Track origins, quantity kinds and rounding as separate dependencies."
---

# Mathematical physics, units and invariance

## Formalize the dimensions first

[Bobbin et al., September 2025 preprint](https://arxiv.org/html/2509.13142v1) encode dimensions in Lean 4 using exponents indexed by base dimensions. Multiplication combines exponents and division subtracts them. Their work includes an abelian group structure, derived dimensions, physical variables and a Lennard-Jones example. The [LeanDimensionalAnalysis repository](https://github.com/ATOMSLab/LeanDimensionalAnalysis) separates dimensional analysis from physical variables. Use these as starting points for expressing an equation, then state the law that justifies its physical interpretation.

For a path length `d`, speed `v` and duration `t`, the ratio `v*t/d` has zero net exponents. A nullspace calculation on the dimension matrix can propose this ratio. Require `d ≠ 0` before using it. The equation `v*t/d = 1` needs an appropriate motion model. A stationary interval at the start can make the equation false if `v` is the later cruising speed. A dimensionless expression alone supplies no motion law.

## Identify exactly what changes

[Allen, November 2026 revision of A Calculus for Units of Measure with Conversion](https://arxiv.org/html/2609.38242v2) gives two abstraction results for terms without unit constants. In the calculus, excluding conversions permits arbitrary rescalings. With conversions, the general invariance guarantee requires coherent scaling of units of the same dimension. The paper also describes a first-order analysis that can certify independence from conversion factors, isolate a residual scale ratio, or decline. The author distinguishes kernel proofs from compiled numerical checks and external functions in the [Lean implementation](https://github.com/ericeallen/lambda-s).

A proposed proof chain for CAD, robot coordinates and camera registration starts with the same distance and clearance expressed in two units. If `k > 0`, prove `gap ≥ required ↔ k*gap ≥ k*required`. The assumption is essential. With zero scale every comparison becomes equality. If a parser multiplies only the gap, a gap of 0.4 mm can appear to satisfy a 0.5 mm minimum because the comparison has become `400 ≥ 0.5`.

## Transfer to change impact

For each property, list the quantities, origins, conversion factors and rounding stages on which it depends. Prove cancellation before omitting a common scale from that dependency list. An absolute position and a displacement share dimensions but react differently to an origin shift. A shared calibration error can cancel in a ratio while invalidating a physical clearance. Compare unrounded values first or prove an enclosure for the rounded computation. The two upstream developments were inspected as research references without local rebuilds.
