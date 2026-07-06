---
title: "Maintenance job: promote"
topics: ["toolbox/jobs/promote"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# promote — lift generalizable knowledge into the global toolbox

Cadence: weekly, active-project brains (DESIGN §12.3, §12.7). The server nominates
candidates by centroid similarity and utility; your job is applying the rubric honestly
— most candidates should probably *not* pass.

1. Call `maintenance { brain, op: "candidates", task: "promote" }`. The server returns
   high-utility `learned` records whose topic centroid scores above
   `target_similarity` against a global region's manifest.

2. Apply the rubric to each candidate — all four bars must clear, not just some:
   - **Generalizes beyond this repository** — no project-specific paths, names, or
     constraints baked into the claim itself.
   - **Evidence is reproducible outside the project** — a public URL, a standalone
     command, or a general principle; "see file X in this repo" does not qualify.
   - **Not already covered in the target** — actually run `think` against the target
     region before assuming it's new; don't rely on the similarity score alone.
   - **Recently verified or confidence ≥ 0.7.**

3. **Handle `requires` edges as a unit.** If a candidate depends on other records via
   `links`, either promote the whole closure (prerequisites pass the rubric too),
   rewrite the dependency away into the candidate's own body so it stands alone, or
   reject the candidate outright. A global record must never depend on a project-local
   one — no exceptions.

4. For candidates that pass, **rewrite before promoting**: strip project-specific context
   out of the body, generalize the wording so it reads correctly outside this repo, and
   keep the source pointer as a `links` back-reference (a record ref is a **link**, never
   evidence).

5. Write the generalized record into the target region with `learn { brain:
   "<target-region>", …, links: [{ rel: "see_also", to: "<project-brain>:<source-id>" }] }`.
   **The original stays put** — promotion *copies* into the target; it never moves or
   tombstones the source. Note the scope boundary: a scheduled promote run is scoped to
   the project brain it is maintaining, so the cross-region `learn` only lands when the
   target region is in the run's grant. If it is refused as *out of scope*, do not force
   it — record the passing candidate and its generalized body in the job report so a
   host-token pass or a human can enact the copy.

6. There is **no `apply` path for `promote`** — the promotion is the `learn` in step 5;
   calling `apply` with `task: "promote"` errors.

7. Report what promoted, and — just as important — what was rejected and specifically
   why (fails which rubric bar). That rejection log is what lets a human tune the rubric
   over time instead of it silently under- or over-promoting.
