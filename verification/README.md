# Verifying Braind with Lean 4

From the repository root, install the [Lean client](../clients/lean4/README.md) once. Replay the proofs and test the Rust boundaries together.

```sh
./install.sh --lean4 --verify-braind
cargo test --locked -p brain-embed -p brain-search -p brain-store --lib
```

The first command reads this checkout and uses a private build directory. It leaves the running daemon, data, harness registrations and global instructions alone. The installer pins Aeneas b89ab1e and its matching Charon and Rust compiler. The [toolchain](lean-toolchain) pins Lean 4.36.0. Set an absolute disk-backed `TMPDIR` if the default `/var/tmp` has insufficient quota.

## What can we rely on?

| Decision | Checked claim | Boundary to review |
| --- | --- | --- |
| Can a cursor move past a hole? | [firstGap](Controls.lean) proves the extracted [advance loop](../crates/brain-store/src/bus/advance.rs) terminates for every pair of signed 64-bit positions. Replays leave the cursor fixed. A new acknowledgment advances exactly to the requested slot if all intervening slots may be skipped. Otherwise the result names the first missing slot. | The caller supplies the skip predicate. The store validates identities and sent evidence, sorts each source and persists receipts. The theorem covers one transition, including both machine endpoints. |
| Can a partition stop reading early? | [pageLimit](Controls.lean) proves the [Rust limit](../crates/brain-search/src/think/page.rs) saturates at the machine maximum. [mergePrefix and exactPage](Partitions.lean) show that keeping each partition's first `offset + max(n, 1) + 1` rows preserves the ordered page and its lookahead. | The merged order restricted to each partition must agree with its local order. Use a fixed snapshot, partition-qualified identities, valid pointers and counts representable by the underlying store. The claim ends before live assembly and token budgeting. |
| Does every query token get a fresh maximum? | [score](MaxSim.lean) proves the [production scoring loops](../crates/brain-embed/src/maxsim.rs) terminate and compute the specified left folds for arbitrary token counts and total callbacks on valid indices. No associativity of addition is needed. | The adapter in [brain-embed](../crates/brain-embed/src/lib.rs) supplies the four-lane dot product, zero floor, floating-point maximum, addition and initial sum. The naive implementation stays independent. |
| When does an improved match help? | [best_le, dominates and jointRerank](MaxSim.lean) show that if every old match has an equal or better replacement for the same query token, the new score cannot decrease. Reordering or duplicating document tokens preserves that score. This carries through a common normalization with nonnegative MaxSim weight and equal other contributions. | Integer dot scores and rational blend arithmetic model exact comparisons. The concrete integer backend witnesses the assumptions. Float rounding, overflow, quantization, candidate recall and learned relevance remain separate questions. |

The exact row comparison is update time descending, attachment index ascending, then row reference descending. Within a partition, [SQLite](../crates/brain-store/src/collections.rs) orders equal timestamps by descending item ID or document key. This works because the collection prefix is fixed. The tests compare the limited merge to a full ordering on tied fixtures in two partitions.

Two checked counterexamples constrain [semantic search](../crates/brain-search/src/think.rs). `densePruningCanLoseWinner` shows that a dense top-one cut can discard the best late-interaction candidate. `singletonPools` shows why a score of 1 in one brain and 9 in another tie after separate singleton normalization, yet order strictly under their joint mean 5 and population deviation 4. The Rust test checks joint ranking even with identical group IDs across brains. Never infer full-corpus recall from the prefix theorem.

Braind starts each maximum at zero. This matters when every dot product is negative and for empty documents. Compare the [original ColBERT formulation](https://arxiv.org/pdf/2004.12832#page=4). The tests cover all 625 two-by-two integer score matrices over −2 through 2, duplicated tokens, signed zero, non-finite inputs and parity with the reference kernel on larger floating-point matrices.

## Replay and review

[The Rust driver](../clients/lean4/src/verify.rs) copies a closed list of source inputs into a fresh directory. [kernels.rs](kernels.rs) imports the production modules by path using the workspace's Rust 2021 edition. Charon exports a single crate. The driver checks its JSON, crate identity and error flag before Aeneas runs. Generated Lean is never patched or reused between runs.

[Audit.lean](Audit.lean) reuses the client's [proof indexer](../clients/lean4/example/ProofIndex.lean). It requires theorem declarations and permits only `propext`, `Classical.choice` and `Quot.sound` in the transitive axiom set. Warnings fail the build. The driver compares the Lean version, statements, selected dependency edges and axioms to the reviewed [index](index.json). A changed index needs human review alongside the definitions and assumptions behind each name. The printed statements omit definition bodies and the selected edges omit some dependencies. Git versions all inputs together.

Rerun both commands after changes to the kernels, adapters, ordering, normalization, skip policy or proof inputs. Review the surrounding Rust as well as the proofs. For a negative control in a disposable checkout, return the old position after a successful advance, omit the lookahead increment, or read column `i` instead of `j` in the inner score loop. Each change should break its respective proof.
