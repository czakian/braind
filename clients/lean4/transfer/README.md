# A shortest route and a proved Rust decision

Start with the [question and reasoning](../research/transfer.md). The graph proof and the Rust implementation meet at `affordableRoute`. The premise is a feasible walk plus a proof that its cost is no greater than that of any competing walk. The implementation receives only three unsigned integers. It cannot establish that premise on its own.

## Replay

Copy this directory into a writable temporary directory on a filesystem with adequate space and run the commands from the copy. Use the [Braind Lean client](../README.md), Lean 4.36.0, Rust nightly 2026-11-25 for Charon 0.1.341, Aeneas b89ab1e and `jq`. The latter checks that the exported JSON is complete. Generated files stay in the copy. Run serially with several GiB available.

```sh
set -eu
rustc --edition=2024 --test budget.rs -o budget_test
./budget_test
charon rustc --preset=aeneas --sysroot default -- --crate-type=lib --edition=2024 budget.rs
jq -e '.has_errors == false and .translated.crate_name == "budget"' budget.llbc
aeneas -backend lean budget.llbc
export LEAN_PATH="$PWD:$(cd ~/.local/share/braind/lean4/b89ab1e/backends/lean && lake env printenv LEAN_PATH)"
lean -j1 -DwarningAsError=true -o Routes.olean Routes.lean
lean -j1 -M4200 -DwarningAsError=true -o Budget.olean Budget.lean
lean -j1 -M4200 -DwarningAsError=true BudgetProof.lean
```

The Rust test compares 120 boundary combinations against a widened sum. The Lean proof quantifies over all three U32 inputs in the Aeneas semantics. The total postcondition rules out failure and divergence. External assumptions include Rust compilation, extraction, Aeneas models, and faithful representation of the graph and resource units.

For a negative control change `next <= capacity - spent` to `next < capacity - spent` in the disposable Rust file. Capacity five and a three-unit prefix followed by two must succeed. The test should fail. Independently regenerate the definitions and recheck the unchanged proof. Expect a mismatch in `fits_spec` between strict and inclusive comparisons. A timeout or missing dependency is inconclusive.

## Evidence from 12 December 2026

The proof runs reported only `propext`, `Classical.choice` and `Quot.sound` across the audited declarations. The reachability cut and impossibility of a location-only predicate used no axioms. The strict mutation failed at the comparison in `fits_spec`. The graph defines no device geometry or probabilistic policy. A path in this model need not correspond to a physically executable route.
