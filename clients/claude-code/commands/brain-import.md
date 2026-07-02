---
description: Import an exported brain directory — merge (default) or replace; idempotent
allowed-tools: mcp__brains__import_brain, mcp__brains__list_brains
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "brain import merge replace export directory"`,
   `filter: {kind: "skill"}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result.
3. Follow the fetched playbook if present.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

`/brain-import` wraps `mcp__brains__import_brain` (§10, §11.3).

1. **Identify the target brain and export path.** Check with `mcp__brains__list_brains`
   if unsure whether the brain exists yet — `import_brain` accepts either an existing
   brain name or implicitly creates one from the export manifest.

2. **Choose mode:**
   - `mode: "merge"` (default) — union by record id.  Conflict (same id, both modified
     since common ancestor) keeps the newer `updated_at` and journals the loser.
     Tombstones win (a forget anywhere is a forget everywhere).  Import is idempotent —
     re-importing the same export is a no-op, so periodic import from a synced directory
     is a valid replication mode.
   - `mode: "replace"` — wipe and rebuild from the export.  Use when you want to
     completely reset a brain to a known state (e.g. restoring a backup).

3. **Encoder mismatch:** if `manifest.encoder != brain.encoder`, the server automatically
   re-embeds imported records with the local encoder.  Vectors never travel — the text is
   the source of truth.

4. **Call `mcp__brains__import_brain { brain, path, mode? }`.**

5. **Report** record counts imported, any merge conflicts surfaced, and whether a
   re-embed pass ran (and its model id) so the user understands what changed.
