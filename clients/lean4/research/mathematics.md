---
title: "Formalize hard mathematics through reductions and reusable interfaces"
kind: insight
tags: ["lean4","mathematics","formalization","combinatorics","analysis","research"]
summary: "Find a stronger intermediate theorem that separates existence, improvement and classification, as in the entropy proof of polynomial Freiman–Ruzsa. Bundle analytic side conditions as in Carleson. Lift a countable theorem to a larger space only with the required density, continuity and measurability arguments. Check the exact generality of each Lean declaration."
---

# Formalize hard mathematics through reductions and reusable interfaces

## Replace the final theorem with a stronger intermediate problem

Gowers, Green, Manners and Tao's *On a conjecture of Marton* first appeared on arXiv on 9 November 2023 and was published in *Annals of Mathematics* on 12 March 2025. It proves polynomial Freiman–Ruzsa in characteristic two. Its useful technique is an entropy reformulation. Minimize a continuous functional consisting of Ruzsa distance plus penalties measuring distance from fixed reference distributions. A separate improvement proposition rules out a minimizer with positive Ruzsa distance, and a lemma for zero distance identifies subgroup structure. This separates the difficult inequality from existence and structural classification. [Original argument, Section 2](https://arxiv.org/html/2311.05762v2) and [journal publication](https://annals.math.princeton.edu/2025/201-2/p05).

The inspected Lean solution exposes a reusable theorem for finite nonempty subsets of abelian groups of exponent two. Small doubling yields fewer than `2 * K ^ 12` cosets of a subgroup no larger than the subset. Its interface constructs the required module instance locally before applying the internal theorem. [Public Lean solution](https://github.com/teorth/pfr/blob/master/PFRPalomar/Solution.lean).

Proposed transfer to calibration optimization is to separate existence of a minimizer, a local improvement lemma and the characterization of zero residual. Compactness proves existence, without supplying an executable optimizer or its convergence.

## Bundle analytic assumptions and preserve the boundary of generalization

Becker and collaborators' *Formalizing Carleson's Theorem in Lean*, submitted 25 September 2026, is a formalization preprint. The project derives almost-everywhere convergence of Fourier partial sums for continuous periodic functions from a metric-space operator estimate. Its mathematical decomposition passes through linearized, finitary and discrete statements. The `ProofData` pattern bundles recurring assumptions and extends a smaller statement-level interface with proof-specific data. [Paper and design discussion](https://arxiv.org/html/2609.31334v1).

The inspected `ProofData` class contains bounded measurable sets, finite-range scale functions and an operator bound. It also proves a shared scale-bound existence lemma, keeping those side conditions out of later calculations. [Frozen Lean artifact](https://github.com/fpvandoorn/carleson/blob/AFM-frozen/Carleson/ProofData.lean).

The paper records a counterexample to an overgeneralized regularization lemma. Hölder control inside a supported ball need not provide global control in arbitrary metric spaces. The repair strengthens control to a larger ball and propagates changed constants. Proposed transfer to sensor-domain bounds is to package the domain and regularity assumptions together, then prove each extension across its boundary. The repository explicitly says the broader `carleson_hunt` result still depends on `sorry`. [Artifact scope and limits](https://github.com/fpvandoorn/carleson).

## Prove a manageable case and a separate lifting theorem

Sonoda and collaborators' peer-reviewed ITP paper, published 16 July 2026, formalizes Rademacher generalization bounds and Dudley's entropy integral. Under its measurability and sampling hypotheses, with positive sample size and `b > 0`, `|f_i(x)| ≤ b` and `ε ≥ 0`, it proves `P(UD_n ≥ 2 R_n + ε) ≤ exp(-ε² n / (2 b²))`. Here `R_n` is expected Rademacher complexity. The proof combines symmetrization and McDiarmid's inequality. The authors first prove results for countable indices, then lift them to separable parameter spaces through a countable dense subset, continuity and domination under integration. Dudley chaining decomposes a function into increments from finite covers plus a controlled remainder. [Publication record](https://drops.dagstuhl.de/entities/document/10.4230/LIPIcs.ITP.2026.8) and [paper methods and hypotheses](https://drops.dagstuhl.de/storage/00lipics/lipics-vol382-itp2026/html/LIPIcs.ITP.2026.8/LIPIcs.ITP.2026.8.html).

Proposed transfer to parameterized uncertainty models is to prove the countable theorem and the dense-subset equivalence independently. Uncountable suprema do not inherit measurability automatically. These sources were read and Lean artifacts inspected, without local builds or transitive axiom audits.
