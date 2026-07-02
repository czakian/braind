---
description: Export a brain to a self-contained JSONL+Markdown directory (repo-safe or full-fidelity)
allowed-tools: mcp__brains__export_brain, mcp__brains__brain_status
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "brain export JSONL markdown directory"`,
   `filter: {kind: "skill"}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result.
3. Follow the fetched playbook if present.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

`/brain-export` wraps `mcp__brains__export_brain` with sensible defaults (§10, §11.2).

1. **Identify the brain.** If the user named one, use it.  Otherwise check context for
   the project brain (attached as `project--<slug>-<hash>`).

2. **Choose audience:**
   - `audience: "repo"` (default for project brains) — applies the privacy filter:
     records whose evidence includes a transcript ref are excluded unless marked
     shareable.  Safe to commit in `.braind/exports/` so knowledge rides along in git.
   - `audience: "host"` — full-fidelity export including transcript-derived records.
     Use for host-to-host transfer, not for repo commits.

3. **Choose format:** `format: "both"` (default) produces both JSONL (machine round-trip)
   and Markdown (human audit, diff-able in PRs).

4. **Seed corpus only:** pass `tier: "seed"` to export just the seed corpus as a portable
   unit for replaying into a fresh brain on another host.

5. **Call `mcp__brains__export_brain { brain, out?, format?, audience?, tier? }`.**
   For project brains, the default out dir is `.braind/exports/` in the repo root.

6. **Report** the export path and manifest hash — the hash is the integrity check for
   import.  Mention whether it is full-fidelity or privacy-filtered so the user knows
   what they have.
