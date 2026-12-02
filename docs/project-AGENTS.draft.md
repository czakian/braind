<!-- DRAFT — NOT LIVE. Proposed L2 project directives for the braind
     repo (bootstrap contract: project prose directives are canonical;
     .braind/brain.toml is daemon discovery only). This file is not
     installed, symlinked or auto-read by any harness. Going live is
     gated on owner gate plan/braind-hooks item 14 (first-slice
     adoption) plus an owner decision on placement: repo-root
     AGENTS.md currently holds the GLOBAL instruction file, so these
     project directives cannot take that path until the global
     source moves. Until then this draft is review material only. -->
# Working in the braind repo (draft project directives)

- Brains for this repo: `braind` (project knowledge), the relevant
  `plan/<epic>` ledger for assigned work, `personas` for roles,
  `skills/braind` for the nine procedures. Think with explicit
  `brains` before starting; an assigned plan item is fetched with
  `plan get` as the first act.
- Sub-agents get brain + item + persona and pass explicit
  `brain`/`brains` on every call; they never attach (shared
  transport). Persona adoption is silent.
- Installer and client changes are test-first and proven only in
  isolated scratch (fake HOME, prefix, braind home; recording
  stubs first on PATH). Nothing writes live harness config
  (`~/.agents`, `~/.config`, `~/.claude`, `~/.codex`) or runs a
  live install without the owning gate's explicit pass.
- Digest-safe file publication is the house pattern: compare the
  last-installed sha256 before replacing, refuse edited /
  unmanaged / symlink destinations without `--replace`, stage and
  rename exactly, marker last, roll back on failure. Mirror
  `clients/agents/install.sh` before inventing new mechanics.
- Leave one breadcrumb record per atomic claim (decision, steer,
  falsified approach, hard-won fact, map, open thread) with
  resolving evidence; update the plan ledger with commit refs as
  items move. Mutable exact state belongs in the ledger or a
  `state` collection, never in prose records.
- Independent review runs through the agent-review harness
  (`clients/review`); a reviewer's needs-changes verdict blocks
  merge until findings are fixed or explicitly dispositioned.
