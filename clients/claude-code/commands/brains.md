---
description: Brain attachment and registry — attach, detach, status, list, widen, create
allowed-tools: mcp__brains__attach_brains, mcp__brains__detach_brains, mcp__brains__list_brains, mcp__brains__brain_status, mcp__brains__create_brain, mcp__brains__suggest_brains
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "brains attachment registry management"`,
   `filter: {kind: "skill", topics: ["toolbox/brains"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

The registry is the whole expansion surface (§8.5): a session's attach set is a
*working set*, never a hard boundary on what is reachable.

**NOTE — static-header constraint:** Claude Code MCP sends fixed headers; X-Braind-Session
is not set per request from stubs.  `attach_brains` still creates a server-side session
and returns which brains are configured — use the returned list to populate explicit
`brains` args on subsequent `think`/`learn` calls.

1. **`attach [names…]`** → `mcp__brains__attach_brains { brains: [...] }`.  Use this
   when the user names specific regions.

2. **`attach auto`** → `mcp__brains__attach_brains { auto: true, cwd: "<cwd>" }`.
   Resolves, in order: the project brain (walked up from cwd), any active plan brains,
   then global defaults from config.  Invoke this explicitly when re-attaching mid-session
   or when a subagent did not inherit the session context.

3. **`detach [names…]`** → `mcp__brains__detach_brains { brains: [...] }` to shrink the
   working set when a region is no longer relevant.

4. **`status [brain]`** → `mcp__brains__brain_status { brain }` and summarise in plain
   language: counts by kind, staleness histogram, dup-cluster estimate, index state,
   journal lag, when maintenance jobs last ran.

5. **`list`** → `mcp__brains__list_brains` to cover the *whole registry* — record counts,
   sizes, last activity, encoder, health — so use it to answer "what regions exist" even
   when none are attached.

6. **Widen mid-task** — when `/think` reports weak coverage, call
   `mcp__brains__suggest_brains { query | task }`, read each candidate's `why`, and
   attach the best-ranked one(s).  Manifest similarity ranks candidates; whether a region
   is worth attaching vs. just tangentially related is your call.

7. **`create <name>`** → `mcp__brains__create_brain { name, scope, parent?, seed: true }`
   only after checking `list_brains` / `suggest_brains` first — a brain with no corpus
   has nothing to compose with yet.  Leave `seed` at its default (on) unless specifically
   skipping auto-seed rounds.

8. Always translate registry and status JSON into a short human summary in your reply —
   do not paste raw tool output back at the user.
