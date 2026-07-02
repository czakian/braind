---
description: Distill conversation insights into durable brain records (learn, classify, evidence, link)
allowed-tools: mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__brains__expand, mcp__brains__feedback
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "learn skill capture durable knowledge"`,
   `filter: {kind: "skill", topics: ["toolbox/learn"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

The `learn` tool is pure mechanics. This playbook is the judgment that makes the
resulting record worth having.

**NOTE — static-header constraint:** Claude Code MCP sends fixed headers; there is no
per-session brain context.  Always pass `brain: "<write-target>"` explicitly, or omit
it only if you are certain the session already has a write target set via additionalContext.

1. **Duplicate check first.** Call `mcp__brains__think { query: <candidate insight>,
   filter: {kind: <expected kind>}, brains: [<attached brains from context>] }`.
   If a record already asserts substantially the same thing, stop — hand off to
   `/relearn` instead (patch wording/evidence; supersede if meaning changed).

2. **Classify the kind deliberately** — each kind is a behavioral contract (§3.3):
   - `fact` — a verifiable property of the world or codebase; needs file ref or command.
   - `procedure` — reproducible steps; needs commands with expected output.
   - `insight` — non-obvious conclusion plus derivation; needs synthesized-from ids or benchmark.
   - `decision` — choice + why; needs ADR/PR/commit refs; never decays, only superseded.
   - `metric` — measured quantity at a point in time; carries timestamp.
   - `episode` — what happened in a session; short TTL, distilled later by synthesize.
   - `source` — undistilled corpus material; tier seed.
   Getting this wrong misfires decay half-life, prune eligibility, and promotion path.

3. **Write an atomic body.** One claim, proper title, markdown body sized to the kind's
   contract — atomic kinds are meant to be envelope-sized, not essays.

4. **Extract evidence to the kind's contract**, not whatever is handy:
   - `fact`/`procedure` → file ref (pin the commit SHA) or command with expected output.
   - `insight` → `synthesized-from` ids, a benchmark, or a URL.
   - `decision` → ADR/PR/commit refs.
   If you cannot produce contract-matching evidence, write the record anyway — the server
   lands it at reduced confidence with `needs_evidence` — but try first.

5. **Suggest topics and tags.** Offer `topics` from the controlled taxonomy
   (`rust/async/channels`, `infra/ci/github-actions`) if you recognise the right path;
   otherwise omit and let the server classify via centroid similarity.  Free-form `tags`
   are cheap — use them for anything provisional.

6. **Note prerequisite edges.** If this record presupposes another fragment, add
   `links: [{rel: "requires", to: "<brain>:<id>"}]` — this is what turns records into
   navigable knowledge.

7. **Call `mcp__brains__learn { title, body, kind, topics?, tags?, links?, evidence?,
   brain?, confidence? }`.** Pass `brain` to override the write target; pass `confidence`
   only if you have a real reason to deviate from the kind's default.

8. **Handle `duplicate_of`.** If the near-duplicate gate (cosine ≥ 0.95) fires, inspect
   the existing record — if it is really the same claim, route to `mcp__brains__relearn`
   on that id; force-insert only when it is a distinct fact that happens to be textually
   close.

9. **Report** the resulting record id, kind, and topics back — those are the citation
   tokens for future `/think` calls.
