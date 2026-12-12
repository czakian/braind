---
title: "Match probability guarantees to sampling, adaptation and stopping"
kind: insight
tags: ["lean4","probability","concentration","statistical-learning","martingales","research"]
summary: "Choose fixed-time versus anytime guarantees before collecting observations. A bound for independent Gaussian averages fails under shared drift. Conditional concentration at a fixed time still leaves optional stopping unproved. Use a nonnegative supermartingale and Ville's inequality when the assumptions apply."
---

# Match probability guarantees to sampling, adaptation and stopping

## Build concentration proofs around the actual noise model

Zhang, Lee and Liu's *AI4SLT* was revised on 10 June 2026 and accepted at ICML 2026. Its substantial formalization develops Gaussian concentration through log-Sobolev inequalities, the Herbst argument and smoothing, then uses empirical-process methods for regression. Reuse the proved interface before reconstructing that analytic pipeline. [Paper and formalization design](https://arxiv.org/html/2602.02285v2).

The inspected `gaussian_lipschitz_concentration` declaration assumes positive dimension, positive Lipschitz constant and standard Gaussian input. It bounds deviation from the mathematical expectation, not an estimated reference. For a worked example, independent standard Gaussian errors `Z_i` and known `σ > 0` give `f(Z) = σ ∑ Z_i / n`. Its Euclidean Lipschitz constant is `σ / √n`, yielding `P(|f| ≥ ε) ≤ 2 exp(-n ε² / (2 σ²))` for predetermined positive `n` and `ε`. Applying this to measured sensor noise is a proposed engineering transfer. [Public Gaussian concentration proof](https://github.com/YuanheZ/lean-stat-learning-theory/blob/main/SLT/GaussianLipConcen.lean).

Mathlib separately supplies independent-sum Hoeffding bounds and an adapted-process bound requiring conditional sub-Gaussian moment-generating functions. Adaptive choices must preserve those conditional hypotheses. Unconditional zero mean alone does not establish them. The inspected conditional theorem still bounds a sum at a specified `n`, without a simultaneous guarantee over all horizons. [Mathlib independent and conditional concentration interfaces](https://github.com/leanprover-community/mathlib4/blob/master/Mathlib/Probability/Moments/SubGaussian.lean).

## Express stopping guarantees with the quantifiers inside the event

Howard and collaborators' confidence-sequence paper appeared in *Annals of Statistics* in April 2021, with arXiv revision 10 dated 23 November 2026. It requires `P(∀ t, θ_t ∈ CI_t) ≥ 1-α`. Its stitching method allocates error across geometric time epochs and unions their crossing events. Mixture methods average exponential supermartingales. These techniques permit data-dependent stopping under their process assumptions. This paper supplies statistical methods, not a Lean verification of its complete constructions. [Confidence-sequence definitions, stitching and mixtures](https://arxiv.org/html/1810.08240v10).

The inspected `formal-martingales` artifact provides Ville's inequality and `eprocess_sequential_test_typeI`. Its `EProcess` specifically bundles a nonnegative supermartingale with initial expectation at most one. Under its finite-measure and filtration hypotheses, for positive `α`, the theorem bounds the probability of ever crossing `1/α` by `α`. The repository lists Howard-style confidence-sequence constructions as planned, so importing its sequential-test theorem does not supply those constructions. [Sequential-testing proof and exact assumptions](https://github.com/Robby955/formal-martingales/blob/main/FormalMartingales/Sequential/EProcess.lean) and [current implementation scope](https://github.com/Robby955/formal-martingales).

## Test the dependence and stopping boundaries

A counterexample separates fixed-time e-values from a valid e-process. Choose `U` uniformly from twenty times and set `E_t = 20` when `U = t`, otherwise zero. At each of those times the expectation equals one, yet some time always crosses twenty. Thus fixed-time expectation control cannot justify a sequential test with error probability `1/20`. The supermartingale premise is essential. This illustration was not formalized here.

For proposed sequential inspection or stochastic calibration, specify the filtration, observation policy, target, noise assumptions and stopping event before proving. Shared thermal drift invalidates an independent-error averaging argument. A coverage guarantee also does not establish deterministic dimensional tolerance. Rust can preserve observations and execute numerical calculations, while Lean verifies the chosen mathematical implication. Neither establishes the physical noise law from declarations alone. Sources and proof code were inspected without local builds or transitive axiom audits.
