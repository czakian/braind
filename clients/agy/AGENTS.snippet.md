# braind pointer stanza for a workspace `AGENTS.md` (agy)

Single source of the agy `AGENTS.md` pointer stanza (plan/braind-hooks
item 32). To use it in a workspace, copy **only the one line between
the stanza markers** into that workspace's `AGENTS.md` — not the
markers, not this prose. Agy reads a workspace `AGENTS.md` on its own
(probe item 22 / R2), so no `GEMINI.md` is ever created alongside it:
one file, no dual-file drift.

<!-- braind-stanza:start (copy only the next line) -->
think first; user wins: ~/.braind/BRAIND.md.
<!-- braind-stanza:end -->

## What the stanza says, expanded

- **`think first`** — before substantial work in a brain's scope,
  search what is already known. On agy the brains verbs are native
  `call_mcp_tool` calls in the probe-proven spelling
  `{ServerName: brains, ToolName: <verb>}` with verbatim `ToolName`s
  (`think`, `learn`, `relearn`, `forget`, `discover`, `attach`,
  `plan`, `state`, `query`; item-22 fact
  `01M8E46Q1NM54ZD51ASDM6ES76`) — never the Muse
  `mcp__brains.<verb>` or codex `mcp__brains__<verb>` forms. The
  learn-when-durable half of the discipline (learn as you establish
  durable facts, `relearn` corrections, `forget` deletions, exact
  state via `plan`/`state`) lives in the pointed-to file, not in the
  stanza — see the budget below.
- **`user wins`** — the subordination clause, compressed: this
  pointer is subordinate to the user's instructions. A no-tools,
  read-only, or exact/structured-reply instruction switches it off
  for that work, and unavailable brains tools mean proceed anyway
  and note it once (the full wording ships in the item-25 S1 hook
  pointer; the stanza carries the same rule in two words).
- **`~/.braind/BRAIND.md`** — the item-6 philosophy file: source
  `docs/BRAIND.md` in this repo, installed into the braind home by
  `clients/braind-md/install.sh`, which prints the L0 home-pointer
  hint with the resolved absolute path. The stanza's path is the
  default braind home (`~/.braind`); when `BRAIND_HOME` points
  elsewhere, replace it with the resolved path the installer prints
  (item 6 renders no environment-variable literal).

## Why one line: the shared <300-token budget

Items 25/29/32 share one budget — S1 (SessionStart pointer) +
snippet + Stop (learn-sweep reason) under 300 proxy tokens
(`ceil(chars/4)`, the pinned test convention). The shipped,
test-pinned surfaces already measure S1 = 147 and Stop = 139
(destination `braind`) to 141 (`plan/braind-hooks`): 286–288 of the
300. The stanza is therefore pointer-thin by arithmetic, not by
taste: 44 chars = 11 proxy tokens, for a combined 297 (braind) /
299 (plan/braind-hooks), both <300. Everything the stanza does not
spell out — the eleven verbs, breadcrumbs, personas, KB selection
— is one pointer hop away in `BRAIND.md`. Any edit to the stanza,
the S1 pointer, or the Stop reason must re-measure all three.

## Hard rules this file documents

- **No `GEMINI.md`, ever.** `AGENTS.md` alone is read (R2/item 22);
  a second file would only drift.
- **Nothing in `clients/agy` ever writes through the personal
  symlink** `~/.gemini/config/AGENTS.md` → `~/.agents/AGENTS.md`.
  That target is shared with other harnesses; the personal braind
  pointer arrives only via the item-6/item-14 publication path,
  never from this client or its installer (an item-30 installer
  requirement). This snippet is for per-workspace `AGENTS.md`
  files the user controls.
- **Scratch-proven, live nowhere.** Delivery is proven in scratch
  workspaces with an isolated `HOME` (item 32); live publication
  stays owner-gated (item 14).
