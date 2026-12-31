---
title: Learn — capture durable knowledge
topics: ["toolbox/learn"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /learn — distill and record

The `learn` tool is pure mechanics: embed, classify, journal, insert. This playbook is
the judgment that makes the resulting record worth having.

1. **Check for "we already know this" first.** Before writing anything, call `think`
   with a query that captures the candidate insight (add `filter: { kind: ... }` if you
   already know the kind). If a record already asserts substantially the same thing,
   stop — don't `learn` a near-duplicate. Hand off to the `relearn` playbook instead
   (patch if it's just wording/evidence, supersede if the meaning actually changed).

2. **Classify the kind deliberately.** Each kind is a behavioral contract (DESIGN §3.3):
   `fact`, `procedure`, `insight`, `decision`, `metric`, `episode`, `source`, `skill`,
   `persona`. Pick the kind that matches what the record *asserts*, not the one that's
   convenient — a `decision` is a choice-and-why that never decays; an `insight` needs a
   derivation; a `procedure` needs reproducible steps. Getting this wrong misfires
   downstream lifecycle handling (decay half-life, prune eligibility, promotion path).

3. **Write an atomic body.** One claim, proper title, markdown body sized to its kind's
   contract — atomic kinds are meant to be envelope-sized, not essays.

4. **Extract evidence to the kind's contract**, not just whatever's handy:
   `fact`/`procedure` → file ref (pin the commit SHA) or command with expected output;
   `insight` → `synthesized-from` ids, a benchmark, or a URL; `decision` → ADR/PR/commit
   refs. If you genuinely can't produce contract-matching evidence, write the record
   anyway — the server lands it at reduced confidence (at most 0.5) with
   `needs_evidence` rather than rejecting it — but don't treat that as a substitute for
   trying.

5. **Suggest topics and tags.** Offer `topics` from the controlled taxonomy if you
   recognize the right path; otherwise omit and let the server classify via centroid
   similarity. Free-form `tags` are cheap — use them for anything provisional.

6. **Route to the right brain: domain-general or project-specific?** The test: would
   this record be true and useful on a different project? A technique, an API's
   behavior, a general symptom→cause mapping belongs in the technology's **domain
   brain** (attach it if it isn't — `suggest_brains` finds it): an eBPF
   memory-debugging technique goes in the eBPF brain, usable by every future project.
   The **project-specific application** — this symptom in this codebase, this
   configuration under this workload — goes in the project (or plan) brain, with a
   `requires` link to the domain record it builds on. A discovery that genuinely
   spans both is *split*: the general half and the specific half each in its home
   brain, linked — better than one blended record that fits nowhere and helps no one
   later.

7. **Note prerequisite edges.** If this record presupposes another fragment (a recipe
   that needs a config, a claim that only makes sense given another fact), add a
   `links: [{ rel: "requires", to: ... }]` entry — this is what turns a pile of records
   into navigable knowledge. Cross-brain edges are first-class (§3.3): the project
   record's `requires` pointing into the domain brain is exactly the shape step 6
   produces.

8. **Call `learn { title, body, kind, topics?, tags?, links?, evidence?, brain?,
   confidence? }`.** Only pass `brain` to override the session's default write target;
   only pass `confidence` if you have a real reason to start below/above the kind's
   default.

9. **Handle `duplicate_of`.** If the near-duplicate gate (cosine ≥ 0.95) fires, don't
   reflexively force-insert. Inspect the existing record — if it's really the same
   claim, route to `relearn` on that id; force-insert only when you're confident it's a
   distinct fact that happens to be textually close.

10. Report the resulting record id, kind, and topics back to the user — that's the
    citation they'll use next time they `think` for it.
