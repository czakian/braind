---
description: Correct existing knowledge — patch wording/evidence in place or supersede with a new record
allowed-tools: mcp__brains__think, mcp__brains__relearn, mcp__brains__expand
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "relearn correct existing knowledge patch supersede"`,
   `filter: {kind: "skill", topics: ["toolbox/relearn"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

`relearn` gives you two mechanics; the judgment is picking the right one and writing a
correction that is actually better than what it replaces.

**NOTE — static-header constraint:** Claude Code MCP sends fixed headers; there is no
per-session brain context.  Pass `brains: [...]` explicitly to any `mcp__brains__think`
lookup calls.

1. **Locate the target.** If you have an id, use it directly.  If you have a description,
   call `mcp__brains__think { query: <description>, brains: [...] }` and read the hit
   back before mutating — confirm the title and body match what the user means before you
   touch it.  Never guess at an id.

2. **Decide patch vs supersede — the rule of thumb:**
   - **Patch** when the correction touches wording, evidence, tags, or metadata and the
     record's underlying *meaning is unchanged* (stale file path, missing benchmark link,
     tighter title).
   - **Supersede** when the correction changes what the record actually *asserts* (the
     finding turns out to only hold under one workload, a decision is reversed).
     Decisions in particular never get silently edited — they get superseded.

3. **Patch:** call `mcp__brains__relearn { id, patch: { title?, body?, tags?,
   evidence?, confidence? }, reason: "..." }`.  The server re-embeds automatically if
   `body` changed.

4. **Supersede:** call `mcp__brains__relearn { id, supersede_with: { title, body, kind,
   topics, evidence, … }, reason: "..." }`.  Write the new record to the same standard as
   a fresh `/learn` — proper title, atomic body, evidence matching the kind's contract.
   The server links old → new in both directions and journals both.

5. **Explain why.** Use the `reason` field — a correction without a reason is exactly what
   future audits and dream replay have to guess at.  State what was wrong and what evidence
   prompted the fix.

6. **Prefer patch over supersede when in doubt** — supersede chains are useful but every
   extra link is one more hop a future `/think` has to follow.

7. **Report** which path you took (patch or supersede) and the resulting id(s) — for a
   supersede, report both old and new ids so the caller can find either.
