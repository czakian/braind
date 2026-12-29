---
name: prove-rs
description: "Run spec-driven Rust IR inspection, VERIFY_RUBRIC_V2 triage, Kani vacuity checks, and clean-room Lean 4.36/Aeneas replay via braind-prove-rs."
allowed-tools: mcp__brains__think, mcp__braind-prove-rs__status, mcp__braind-prove-rs__inspect_ir, mcp__braind-prove-rs__triage, mcp__braind-prove-rs__check_spec, mcp__braind-prove-rs__check, mcp__braind-prove-rs__replay, mcp__braind-prove-rs__freshness
---

# /prove-rs

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** spec-driven verification of **Rust** functions using the standalone
  daemon-free `braind-prove-rs` MCP server (`status`, `inspect_ir`, `triage`,
  `check_spec`, `check`, `replay`, `freshness`). Keep raw `.llbc`, `.mir`, and `.ll` out
  of context; use the `lean4` (`lean-beam-mcp`) MCP server directly for
  interactive tactic stepping.
- **Loop:** `status` -> `inspect_ir` -> `triage` (`ProofGoalSpec` +
  `VERIFY_RUBRIC_V2` atomic booleans; advisory uncalibrated estimates only,
  never proofs) -> `check_spec` (bounded Kani vacuity) -> interactive Lean 4
  (`lean4` MCP) -> `replay` (`brain-verify/manifest@2`, returns
  `proof_evidence_refs` for `brains.learn` `type: "proof"`) -> `freshness`.
- **Security:** executing tools fail closed unless `repo_root` is under
  `$BRAIND_HOME/prove-rs.toml` `trusted_repo_roots` (empty by default). Child
  env clears API keys and `BRAIND_TOKEN`. Live triage requires a
  `zero_output_tokens == true` adapter (`gemini` or `openai` `/v1/decisions`
  API key; local `openai_compat` is rejected at preflight — use `braind-decide`
  for `openai_compat`). `profile: "fixture"` is offline test data only.
- **Commit policy:** commit `verify.toml`, `lean-toolchain`, handwritten
  `.lean`, `index.json`, and `[[negatives]]` mutants; never `.llbc`, Aeneas
  `.lean`, or `.olean`.

Fetch the evolving procedure from `skills/braind`:
`mcp__brains__think {query: "procedure prove-rs VERIFY_RUBRIC_V2 ProofGoalSpec replay", brains: ["skills/braind"], filter: {kind: "skill"}}`.

For iteration use `check` with the same root and manifest as `replay`. Read
`profile.reused_receipt` and pass the inner `receipt` to `freshness`. Supply
`symbol` for direct and downstream theorem hints. Use `refresh: true` to
invalidate, or `replay` with `memoize: false` for independent validation.
