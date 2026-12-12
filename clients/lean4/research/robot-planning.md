---
title: "Compose robust robot skills with budget-aware task plans"
kind: insight
tags: ["lean4","robotics","planning","uncertainty","temporal-logic"]
summary: "Compose reachable funnels by full-state inclusion and use an automaton for task order. Preserve remaining resources in the planning state. Arrival costs one and four at the same pickup have different feasible continuations when capacity is five. A cheaper arrival proves existence, not universal feasibility."
---

# Compose robust robot skills with budget-aware task plans

## Two levels of planning guarantees

Majumdar and Tedrake's funnel-library work appeared in IJRR in 2017. A funnel encloses trajectories of a modeled feedback-controlled system from an inlet set, for every disturbance profile within specified bounds. Composition requires the first outlet to lie inside the next inlet, including velocity and other state variables. Obstacle avoidance concerns the occupied funnel, not just its nominal path. Unlike fixed-trajectory clearance, this addresses deviations corrected by feedback. The paper distinguishes its continuous-time construction from a sampled approximation that does **not** provide an exact funnel certificate. Its experimental implementations use that approximation. [Funnel libraries, particularly Sections 4.2, 4.3 and 5](https://arxiv.org/pdf/1601.04037), [MIT publication record](https://dspace.mit.edu/entities/publication/acd45a3f-21e7-4cbc-8643-74ea60c53556).

Yin and colleagues' May 2026 preprint adds task order and resource limits through consumption Markov decision processes with set-valued transitions. Probabilities select successor sets, while an adversary resolves outcomes within each set. The objective maximizes worst-case finite-trace temporal-logic task satisfaction among resource-feasible strategies. Resource feasibility and task success have different quantifiers. The model tracks a task-automaton state and remaining resource, in addition to location. These are guarantees relative to the supplied discrete model. [Resource-Constrained Robotic Planning in the face of Mixed Uncertainty](https://arxiv.org/html/2605.05797v1).

## Worked application and failure case

Consider an abstract robot mission that must pick up a package before delivery, avoid a forbidden region and respect an energy budget. Model each available feedback skill by an inlet, a reachable tube, an outlet and a conservative consumption bound. A task automaton remembers whether pickup occurred. The planning state also remembers remaining energy. A separate refinement argument must justify transition coverage, proposition labels, costs and probabilities against the continuous model.

Take deterministic singleton successors, capacity five and no reloads. Two start-to-s actions cost one and four. An s-to-goal action costs two. A per-location minimum-cost calculation retains that departure using cost one, but extending the feasible cost-four prefix consumes six. This challenges the all-prefix wording of the preprint's Lemma 1(6). The [Lean example](../transfer/Routes.lean) proves that no location-only decision works for both histories in this simplified graph. It makes no claim about the later budget-unrolled planner. Endpoint positions can likewise match while terminal velocities violate the next funnel's inlet.

This transfers to manufacturing workflows and repair procedures. Automata can track required operation order, and explicit resources can track consumables or permitted retries. A completed operation's output contract must satisfy the next operation's preconditions.

## Trying the method in Lean

The CMDPST authors provide Python research software and instructions involving Lydia for temporal-logic translation. Source inspection confirms numerical planning code, not a Lean proof artifact. The upstream experiments were not reproduced here. [CMDPST repository](https://github.com/yihaoyin/CMDPST), [planning implementation](https://github.com/yihaoyin/CMDPST/blob/main/MDPST.py).

A proposed first Lean development should use finite states, integer budgets, rational probabilities and an explicit finite horizon. Prove resource preservation and a policy's worst-case success lower bound by induction over the horizon. This deliberately narrows the paper's finite-but-unbounded trace semantics. Treat an externally generated task automaton as a separate equivalence obligation. Rust can generate candidate policies and tables for exact checking.

For continuous skills, separately reconstruct the funnel invariant and outlet-to-inlet inclusion theorem with their ODE and disturbance assumptions. These Lean transfers remain proposed work. Neither a numerical solver result nor an abstract planning theorem establishes that the physical system satisfies its model.
