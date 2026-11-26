---
name: serena
description: "Ground code claims through the Serena symbol indexer (the serena MCP server): map modules, follow references, verify symbols instead of re-reading whole files. Use when navigating or reviewing code in a repo Serena has indexed."
allowed-tools: mcp__serena.get_symbols_overview, mcp__serena.find_symbol, mcp__serena.find_referencing_symbols, mcp__serena.activate_project, mcp__serena.list_dir, mcp__serena.find_file, mcp__serena.search_for_pattern
---

# /serena

**Contract** — fixed here; the project rules evolve with the repo:

- **For:** grounding code claims in the symbol index rather than in
  whole-file reads: `get_symbols_overview` to map a module, `find_symbol`
  for a definition, `find_referencing_symbols` for its callers.
- **One project per repo:** Serena activation is server-global. Only the
  root session calls `activate_project`, once, at survey time (or when
  Serena reports no active project) — sub-agents never activate or switch
  the project; a mid-flight switch breaks every sibling's lookups.
- **Scope mirrors brains:** the active Serena project follows the frontier
  the way the attach set does — switches happen only at plan-stage seams,
  by the root, never inside a dispatched phase.
- **Fallback:** with no Serena server or no active project, ground with
  file reads and search instead, and say so; never guess a symbol's
  definition or caller set.
- **Never:** treat the index as proof the files match — check the file
  when a finding rests on exact text.

The root `install.sh` registers the `serena` MCP server for Muse
(`uvx --from git+https://github.com/oraios/serena serena start-mcp-server`,
the same command Claude's plugin runs). If its tools are absent, the
registration or the workspace trust is missing (Muse only loads MCP
servers in a trusted workspace).
