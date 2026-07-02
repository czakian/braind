---
description: Retire a record — locate, confirm, tombstone (default) or hard-delete
allowed-tools: mcp__brains__think, mcp__brains__forget, mcp__brains__expand
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "forget retire tombstone record"`,
   `filter: {kind: "skill", topics: ["toolbox/forget"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

`forget` is one call; the judgment is making sure you are forgetting the right thing and
that the person asking understands what "forgotten" means here.

**NOTE — static-header constraint:** Claude Code MCP sends fixed headers; there is no
per-session brain context.  Pass `brains: [...]` explicitly to any `mcp__brains__think`
lookup calls.

1. **Locate the target.** An explicit id needs no further check.  A description needs a
   `mcp__brains__think` lookup first — confirm the hit is the right record before
   proceeding.  Do not chain a fuzzy match straight into a destructive call.

2. **Confirm before acting on a description match.** Show the matched title/body to the
   user and ask before calling `mcp__brains__forget`, unless they have already been
   explicit enough that the match is beyond doubt.  Forgetting by id is unambiguous;
   forgetting by description is a judgment call the user should get to veto.

3. **Default to a tombstone.** Call `mcp__brains__forget { id }`.  The record is excluded
   from `mcp__brains__think` immediately, but the row stays in Lance and the journal for
   audit.  This is almost always the right choice.

4. **`hard: true` only when the row itself must not persist** — secrets that leaked into a
   body, a record written to the wrong brain, or an explicit user request to delete.  Even
   then: the *journal entry* (with the full prior record) remains as the audit trail.  If
   the user's intent is "I never want this discoverable again," say plainly that `hard`
   removes the live row but not the history.

5. **Check for load-bearing records first.** If the record is the target of a live
   record's `links` edge or cited as evidence elsewhere, flag that before tombstoning —
   forgetting it will leave a dangling edge for dream to repair later.  Fine occasionally,
   worth surfacing rather than doing silently at scale.

6. **Report** what was forgotten (id, title), whether it was soft or hard, and remind the
   user that a soft forget is reversible via `/relearn` or journal replay — a hard forget
   is not.
