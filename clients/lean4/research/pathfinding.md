---
title: "Certify shortest routes and unreachable results"
kind: insight
tags: ["lean4","pathfinding","shortest-paths","graph-certificates","routing"]
summary: "A valid path alone does not certify optimality. Pair a route with potential inequalities on every edge. Require a source-rooted witness or decreasing ranks to exclude a disconnected zero-cost predecessor cycle. Prove unreachability with a closed set excluding the destination. Apply the pattern to service sequences."
---

# Certify shortest routes and unreachable results

## Identify the theorem actually delivered

Mechanically verified shortest-path algorithms have mature precedents outside Lean. The Isabelle AFP Dijkstra development assumes finite vertex and edge sets, a source belonging to the graph, and nonnegative weights. Its `dijkstra_correct` theorem refines a specification of shortest-path maps. Those hypotheses belong in any proposed Lean interface. [AFP Dijkstra assumptions and correctness theorem](https://isa-afp.org/browser_info/current/AFP/Dijkstra_Shortest_Path/Dijkstra.html)

The recent IsaGraphLib preprint, revised 29 November 2026, reports termination, correctness and optimality for Dijkstra, separating algorithm proofs from data-structure implementations and refining algorithms to imperative code. It publishes formal-development references and an archived artifact. These are Isabelle/HOL results. The paper and AFP theorem sources were inspected here, without rebuilding either development. [IsaGraphLib preprint and artifact references](https://arxiv.org/html/2611.20039v2)

Check A* claims especially carefully. Krustev's 2020 industrial Coq experience report explicitly verifies production of a valid path and leaves optimality unverified. Extracted code was adapted for F# integration. It provides evidence for selective verification in electrical CAD, with that restricted guarantee. A proposed Lean A* verification must state its heuristic assumptions, reopening policy, termination conditions and optimality conclusion separately. [Industrial A* verification scope](https://arxiv.org/html/2007.00695v1)

## Use certificates with both bounds and reachability

Alkassar and colleagues' 2013 certifying-computations paper verifies a shortest-path checker using VCC and Isabelle. Its certificate combines distance labels, predecessor edges and natural-number depths. Edge inequalities provide lower bounds, while predecessor equalities and strictly decreasing depths reconstruct source-rooted paths. Explicit infinity values represent unreachable vertices. The paper also treats finite-width arithmetic in the C checker rather than assuming mathematical integers behave like machine integers. [Verified shortest-path certificate construction](https://arxiv.org/html/1301.7462v1)

The inspected AFP artifact exposes `correct_shortest_path`, concluding that every vertex's certified distance equals its shortest-path distance under the locale assumptions. Its `dist_le_cost` lemma proves the lower-bound direction by induction on walks. This supplies a reusable proof pattern for the accompanying Lean potential certificate. An explicit candidate path supplies the upper bound, and equality of the bounds establishes optimality. [ShortestPath theorem and proof source](https://isa-afp.org/browser_info/current/AFP/ShortestPath/ShortestPath.html)

The counterexample is an isolated source s and a disconnected zero-cost cycle u → v → u. Assign all three vertices distance zero and let u and v name each other as predecessor. Edge inequalities and predecessor distance equalities hold, yet neither vertex is reachable from s. A depth requirement that decreases along predecessors excludes this circular justification. A path witness and its checked source endpoint also exclude it.

## Transfer to routing and engineering plans

A proposed Lean checker can accept Rust-generated routes, exact rational or bounded integer costs, and lower-bound certificates against an independently pinned graph. Validate every edge, endpoint, cost and arithmetic bound. Preserve a separate unknown result for timeout, exhausted budgets or rejected certificates.

For a proposed unreachability certificate, provide a vertex set R containing the source, excluding the target, and closed under every outgoing edge of the declared graph. Walk induction then prevents reaching the target. Graph completeness is essential to applying that conclusion to a larger system.

Transfer this method to bench-service planning by making vertices assembly states and edges permitted removal operations with nonnegative effort. The certificate can establish a cheapest modeled sequence. Mechanical accessibility, valid state transitions and completeness of available operations remain separate engineering obligations. The accompanying [Lean example](../transfer/Routes.lean) proves the abstract lower bound, optimality from a witness, and the closed-set criterion. Applying it to actual service operations requires a separate engineering model.
