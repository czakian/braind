---
title: Procedure — prove-rs
kind: skill
topics: ["braind/prove-rs", "lean4/verification"]
tags: ["prove-rs", "rust", "lean4", "aeneas", "kani", "verify-rubric-v2"]
evidence: [{"type": "command", "ref": "braind-prove-rs status", "expect": "JSON toolchain probe, trusted_repo_roots, and coord.toml max_concurrent_replays"}]
---

Spec-driven Rust verification via daemon-free `braind-prove-rs` (use `lean4` MCP for interactive tactics).

1. `status`: probes `lean`/`lake`/`charon`/`aeneas`/optional `kani`, `$BRAIND_HOME/prove-rs.toml` `trusted_repo_roots` (empty = fail-closed), and `coord.toml` `max_concurrent_replays`.
2. `inspect_ir {repo_root, symbol, package?}`: extracts Charon LLBC, `-O0` MIR vs `-O2` LLVM-IR, Clippy, and an `aeneas -backend lean` dry-run; inspect `coverage`, `checks`, `loop_obs`, `fan_in_obs`, and `pretty_llbc`.
3. `triage {spec, ir?, profile|profiles}`: scores advisory `VERIFY_RUBRIC_V2` booleans; live profiles need `zero_output_tokens == true` (`gemini`/`openai` `/v1/decisions` only, `fixture` offline); check `worst_contract_status` and `obligations`.
4. `check_spec`: runs bounded `cargo kani` harnesses; `status` is `vacuous` when a harness has no reachable check and `no_harnesses` when there is none to run. An assumption that removes only some paths is not detected.
5. Prove via `lean4`; commit `verify.toml` (`manifest@2`), `lean-toolchain`, handwritten `.lean`, `index.json`, and `[[negatives]]` (never `.llbc`, generated `.lean`, or `.olean`). Freeze and verify specs with `braind verify baseline freeze` / `baseline check`.
6. `replay` and `check` return `{profile, receipt}`; `check` revalidates a cached receipt without taking a replay slot. Cap workers via `jobs` (`--jobs N`), force re-checks with `refresh: true` (`--refresh`), or run clean-room with `memoize: false` (`--no-memoize`). Pass inner `receipt` to `freshness` (`symbol`, `--require-fresh`) and cite `receipt.proof_evidence_refs` (`type: "proof"`), which is empty with a `proof_evidence_withheld` reason unless every negative control ran and passed.
7. Read `profile.refactor_hint` and `--timings` (`negative_ms`, `deferred_module_builds`, `profile.modules`) at 1,000 lines or 10s compile time. Split flat extractions via `rust_extract.lean_partitions` (`imports`) and `lean_root_imports`, keep control-failing helpers with their theorem, and compare receipts using `--no-memoize --no-proof-reuse --no-partition` (`reuse_proofs: false`, `partition_generated: false`).
