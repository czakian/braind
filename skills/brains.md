---
title: Brains — attachment and registry management
topics: ["toolbox/brains"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /brains — attach, detach, status, list, widen

The registry is the whole expansion surface (DESIGN §8.5): a session's attach set is a
*working set*, never a hard boundary on what's reachable. This playbook is about picking
the right working set and reporting what's in it.

1. **`attach [names...]`** — explicit: call `attach_brains { brains: [...] }`. Use this
   when the user names specific regions.

2. **`attach auto`** — call `attach_brains { auto: true, cwd }`. This resolves, in
   order: the project brain (walked up from `cwd`), any active plan brains, then global
   defaults from config. This is what SessionStart normally does automatically — invoke
   it explicitly when re-attaching mid-session (a new cwd, a fresh subagent that didn't
   inherit `BRAIND_SESSION`) rather than assuming context carried over.

3. **`detach [names...]`** — call `detach_brains { brains }` to shrink the attach set
   when a region is no longer relevant to what's being worked on; this doesn't touch
   data, only the session's working set.

4. **`status [brain]`** — call `brain_status { brain }` and summarize the result in
   plain language: counts by kind, staleness histogram, dup-cluster estimate, index
   state, journal lag, and when maintenance jobs last ran. This is what tells a human
   whether a region is healthy or overdue for prune/dedupe/re-ground.

5. **`list [scope?]`** — call `list_brains { scope? }`. This covers the *whole registry*,
   not just what's attached — record counts, sizes, last activity, encoder, health — so
   use it to answer "what regions exist" even when none of them are attached yet.

6. **Widen mid-task** — when `/think` reports weak coverage, call `suggest_brains
   { query | task }`, read each candidate's `why`, and attach the best-ranked one(s).
   This is the judgment call: manifest similarity ranks candidates, but whether a region
   is actually worth attaching (versus just tangentially related) is yours to decide.

7. **`create <name>`** — call `create_brain { name, scope, parent?, encoder?, seed? }`
   only when nothing existing plausibly covers the need (checked via `list_brains` /
   `suggest_brains` first, not as a first resort). Leave `seed` at its default (on)
   unless you specifically want to skip auto-seed rounds — a brain with no corpus has
   nothing to compose with yet.

8. Always translate registry/status JSON into a short human summary in your reply —
   don't paste raw tool output back at the user.
