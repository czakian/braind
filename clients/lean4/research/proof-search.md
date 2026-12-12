---
title: "Find missing mathematical premises and audit AI proof search"
kind: insight
tags: ["lean4","proof-search","premise-selection","mathematics","autoformalization","agents"]
summary: "Sketch a dependency graph before asking for tactics. Retrieve supporting lemmas separately for each gap. Follow dependencies beyond semantic matches and test alternate decompositions. Keep the target fixed, try to refute it and inspect whether its assumptions admit an example. Record the failed searches and compute budget alongside successes."
---

# AI-assisted Lean proof search

## Retrieve a family of lemmas

Suppose an assembly has a bound on every child and an additive wiring equation. A query for the complete application may retrieve only a similar engineering story. Try separate queries for pointwise inequalities under finite sums, reindexing and monotonicity. Check the type of each hit in the project's actual imports. A proof about sets will silently lose duplicate occurrences if the model first collapsed the same component used twice.

[LeanDojo and ReProver, NeurIPS 2023](https://proceedings.neurips.cc/paper_files/paper/2023/hash/4441469427094f8873d0fecb0c4e1cee-Abstract-Datasets_and_Benchmarks.html) made premise selection measurable by recording which declarations proofs used and testing on novel premises. [LeanSearch v2, May 2026 preprint](https://arxiv.org/html/2605.13137v2) adds iterative decomposition, search and revision of the plan. On its 69-query benchmark its authors report 46.1% premise-group recall among the first ten candidates. That measures retrieval against reference groups. A different correct proof can use a different set of lemmas.

[Lean Graph Search, October 2026 preprint](https://arxiv.org/html/2610.22339v1) additionally follows dependencies between declarations. A proposed Braind workflow borrows this idea. Use `think` to find a related technique, follow its evidence, inspect the corresponding Mathlib proofs and search again for the less obvious helper lemmas. A semantic hit in Braind does not establish that a Lean name exists in your pinned environment.

## Test the strategy against a simple baseline

[AlphaProof Nexus, June 2026 revision](https://arxiv.org/html/2605.22763v2) reports nine resolutions among 353 attempted Erdős problems. The authors also ran a simpler generate-and-check loop on those nine successes. It recovered all nine, with higher cost on harder cases. This retrospective subset cannot establish equal success on all 353. The [public proof repository](https://github.com/google-deepmind/alphaproof-nexus-results) distinguishes successful proofs from the wider attempted problem sets.

For an engineering project, freeze the target and allowed assumptions. Give the simple loop and the decomposition approach comparable time. Log model calls, checking time, successful statements, unresolved goals and repair effort on changed inputs. On a stall, change the mathematical representation or isolate a smaller reusable result before sampling more completions.

## Challenge the specification independently

A [June 2026 audit of Lean benchmarks](https://arxiv.org/html/2606.29493v1) distinguishes automatic findings from the smaller subset with mechanical certificates. The [checker project](https://github.com/Shashi456/atp-checkers) supplies reproducibility material. In a physical model, inconsistent clearance hypotheses make every conditional conclusion provable. Require a feasible witness and a case just outside the permitted range. Check that reversing the inequality or weakening a universal quantifier would change an expected outcome. Compare the exact final statement against a separately reviewed challenge. None of the reported search benchmarks was rerun locally.
