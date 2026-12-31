# Verifying Braind with Lean 4

From the repository root, install the [Lean client](../clients/lean4/README.md) once. Replay the proofs and test the Rust boundaries together.

```sh
./install.sh --lean4 --verify-braind
cargo test --locked -p brain-decide -p brain-embed -p brain-search -p brain-store -p brain-verify --lib
```

The first command runs the `brain-verify` integration tests `kernel_integrity`
and `repo_verification_manifest` in a private build directory. The
[registration check](../crates/brain-verify/tests/kernel_integrity.rs)
compares [rustc dependency output](https://doc.rust-lang.org/rustc/command-line-arguments.html#--emit-specifies-the-types-of-output-files-to-generate)
with the declared Rust files and requires a negative control for every kernel.
The full cold replay also checks the Lean
sources, reviewed baseline, index and every control. Use
`braind verify check verification/verify.toml` for repeated local checks.
Neither command needs the daemon.

The installer pins Aeneas b89ab1e and its matching Charon and Rust compiler.
The [toolchain](lean-toolchain) pins Lean 4.36.0. Standalone agents can
replay [verify.toml](verify.toml) via the `braind-prove-rs` MCP `replay` tool
after adding the repo root to `trusted_repo_roots` in `$BRAIND_HOME/prove-rs.toml`.

## What can we rely on?

| Decision | Checked claim | Boundary to review |
| --- | --- | --- |
| Can a cursor move past a hole? | [firstGap](Controls.lean) proves the extracted [advance loop](../crates/brain-store/src/bus/advance.rs) terminates for every pair of signed 64-bit positions. Replays leave the cursor fixed. A new acknowledgment advances exactly to the requested slot if all intervening slots may be skipped. Otherwise the result names the first missing slot. | The caller supplies the skip predicate. The store validates identities and sent evidence, sorts each source and persists receipts. The theorem covers one transition, including both machine endpoints. |
| Can a partition stop reading early? | [pageLimit](Controls.lean) proves the [Rust limit](../crates/brain-search/src/think/page.rs) saturates at the machine maximum. [mergePrefix and exactPage](Partitions.lean) show that keeping each partition's first `offset + max(n, 1) + 1` rows preserves the ordered page and its lookahead. | The merged order restricted to each partition must agree with its local order. Use a fixed snapshot, partition-qualified identities, valid pointers and counts representable by the underlying store. The claim ends before live assembly and token budgeting. |
| Does every query token get a fresh maximum? | [score](MaxSim.lean) proves the [production scoring loops](../crates/brain-embed/src/maxsim.rs) terminate and compute the specified left folds for arbitrary token counts and total callbacks on valid indices. No associativity of addition is needed. | The adapter in [brain-embed](../crates/brain-embed/src/lib.rs) supplies the four-lane dot product, zero floor, floating-point maximum, addition and initial sum. The naive implementation stays independent. |
| When does an improved match help? | [best_le, dominates and jointRerank](MaxSim.lean) show that if every old match has an equal or better replacement for the same query token, the new score cannot decrease. Reordering or duplicating document tokens preserves that score. This carries through a common normalization with nonnegative MaxSim weight and equal other contributions. | Integer dot scores and rational blend arithmetic model exact comparisons. The concrete integer backend witnesses the assumptions. Float rounding, overflow, quantization, candidate recall and learned relevance remain separate questions. |
| Can quota admission overflow or mis-order rejections? | [budgetAdmit](DecideVerify.lean) proves [admit_budget](../crates/brain-decide/src/budget_kernel.rs) terminates without 64-bit unsigned overflow or underflow for all nine `u64` inputs, increments the four counters iff every request and window ceiling holds, and otherwise returns the exact precedence rejection code (`1`–`5`). | [BudgetGuard](../crates/brain-decide/src/budget.rs) defaults to `BudgetLimits::unbounded()` (upstream OpenAI/Gemini account spend limits govern live usage directly) and applies `admit_budget` only when explicit finite caps are configured, counting usage per quota scope in a lock-protected ledger under the coordination directory so separate processes share it; the ledger I/O is tested, not proved. Local Lean/Aeneas `replay` concurrency is bounded via `coord.toml` and `replay-<slot>.lock` under `BRAIND_COORD_DIR`. |
| Do `VERIFY_RUBRIC_V2` triage scores preserve epistemic unknowns, bounds, and check precedence? | [hasAnyCheckIff](TriageVerify.lean) proves [has_any_check_counts](../crates/brain-verify/src/triage_kernel.rs) is true iff at least one of the 6 check-class counts is nonzero. [triageEvalV2](TriageVerify.lean) proves [eval_triage_v2](../crates/brain-verify/src/triage_kernel.rs) matches the pure basis-point specification across all coverage, loop, fan-in, and check-completeness states. An unanswered signal (`Absent` or `Unknown`) is never scored as zero: each weighted mean renormalises over the signals present, and a payoff whose dominant signal is unanswered is `Unassessed`, as is `proptest_fit` with neither of its two signals. Compiler facts still score on their own (no surviving checks or no loops give `Assessed(0)`). [aeneasFitBounds, checkElisionBounds, haltingBounds and kaniFitPrecedence](TriageVerify.lean) prove `Unassessed` vs `Assessed(0)` vs bounded `[0, 10_000]` scores and `kani_fit` precedence (`Unknown` coverage or incomplete MIR → `Unassessed`; `mut_rec`/`has_dyn` under `SupportedConfirmed`/`Blocked` → `Assessed(2_500)`). | Upstream rubric evaluation and IR extraction supply the `u16` signals and `Obs*` facts. Decision-model probabilities remain advisory and uncalibrated unless empirically calibrated against a ground-truth suite. |
| When do two decision models agree on a boolean, pooled signal, or obligation precedence? | [booleanPairConsensus](DecideVerify.lean) proves [adjudicate_boolean_pair](../crates/brain-decide/src/consensus_kernel.rs) validates `[0, 10_000]` basis points and declares `AgreedTrue`/`AgreedFalse` iff both models fall on the same side of `0.50` within `max_spread_bps`. [poolSignalPairSpec and obligationPrecedesSpec](DecideVerify.lean) prove [pool_signal_pair and obligation_precedes](../crates/brain-verify/src/triage_kernel.rs) pool missing/disagreeing signals conservatively and order mandatory obligations strictly deterministically. | Provider adapters supply validated probabilities, and `preflight` checks every selected provider before spending tokens. |
| Can a writer reuse its revision and title index? | [contiguousCommit and nextRevision](ClassifyVerify.lean) prove that the [Rust checks](../crates/brain-store/src/revision_kernel.rs) admit only the immediate successor of a known nonzero commit, and issue the mathematical next revision for every nonnegative signed input below the maximum. Negative values and the maximum return `None`. | The proof covers the two arithmetic decisions. The Lance commit stamp, append order, title lookup, and live shadow checks are integration assumptions exercised in Rust. |
| When is a proof receipt fresh? | [freshnessAdmit](DecideVerify.lean) proves [check_receipt_freshness](../crates/brain-verify/src/freshness_kernel.rs) rejects empty input sets (`Err(1)`) and admits a receipt (`Ok(true)`) iff at least one input is bound and proved verdict, standard axioms, negative controls, obligation digest and input hashes all hold. | [brain-verify](../crates/brain-verify/src/engine.rs) enforces `brain-verify/manifest@2` obligation binding, path containment, single-read snapshotting, SHA-256 hashing and manifest input coverage on disk before calling the pure kernel. |

The exact row comparison is update time descending, attachment index ascending, then row reference descending. Within a partition, [SQLite](../crates/brain-store/src/collections.rs) orders equal timestamps by descending item ID or document key. This works because the collection prefix is fixed. The tests compare the limited merge to a full ordering on tied fixtures in two partitions.

Two checked counterexamples constrain [semantic search](../crates/brain-search/src/think.rs). `densePruningCanLoseWinner` shows that a dense top-one cut can discard the best late-interaction candidate. `singletonPools` shows why a score of 1 in one brain and 9 in another tie after separate singleton normalization, yet order strictly under their joint mean 5 and population deviation 4. The Rust test checks joint ranking even with identical group IDs across brains. Never infer full-corpus recall from the prefix theorem.

Braind starts each maximum at zero. This matters when every dot product is negative and for empty documents. Compare the [original ColBERT formulation](https://arxiv.org/pdf/2004.12832#page=4). The tests cover all 625 two-by-two integer score matrices over −2 through 2, duplicated tokens, signed zero, non-finite inputs and parity with the reference kernel on larger floating-point matrices.

## Verification decisions and their boundaries

[ScanVerify](ScanVerify.lean), [EqVerify](EqVerify.lean) and
[FoldVerify](FoldVerify.lean) prove byte search, byte equality, and the count
of true values on arbitrary slices. [ClassifyVerify](ClassifyVerify.lean)
uses the extracted [Rust decisions](../crates/brain-verify/src/classify_kernel.rs)
to prove the following properties.

- Given one correct match flag per record, the expectation succeeds exactly
  when some flag is true. A conjunction accepts exactly when no phrase is absent.
  The proof pins the marker tables and the UTF-8 bytes for `⊢`.
- Process failures, successful compilation, candidate rejection, veto
  precedence, independent rejection and eligibility for expectation matching
  are checked for every input combination. Given admissible records,
  [acceptRecords](ClassifyVerify.lean) requires an independent rejection and
  pairs a missing Unit case with a rejected Boolean branch. The audit path
  has its own markers.
- Kernel resource failures (deterministic timeout, excessive memory, deep
  recursion and interruption) are vetoes. A `(kernel)` message earns credit
  only when it is one of the listed type errors, so name collisions and
  free-form kernel exceptions are inconclusive.
- [scheduledRejection](ClassifyVerify.lean) checks an additional condition
  for any module run ahead of its manifest position. The failing module
  must own the requested theorem and the diagnostic must match exactly.
  The theorem covers every machine index and match flag. Rust tests check
  the import traversal, ownership lookup, diagnostic decoding and memo hits.
- Missing modules, changed declarations, additions, removals, reordered
  declarations, and unexplained module changes each prevent a clean report.
- The worker limit is exactly the minimum of requested jobs, host slots
  and remaining controls. Tests exercise contention and manifest-order errors.

The adapter decodes Lean JSON, checks severity/kind, folds ASCII case,
computes per-record substring facts and binds secondary messages to declared
theorems. A UTF-8 substring starts on a character boundary because a leading
byte cannot be a continuation byte. The pinned Aeneas cannot iterate the
nested borrowed string tables. The proofs cover their exact contents and the
Boolean aggregations. Tests cover the adapter, including record boundaries.
A trusted operator supplies the proofs and mutants. Arbitrary Lean metaprograms
can manufacture diagnostic text.

The baseline's Lean header parser, duplicate-key allocation, map iteration,
order serialization and SHA-256 implementation remain tested boundaries.
A whole-module digest catches changes the declaration diff misses.
File and process isolation, local cache integrity, OS slot locking,
compiler translation, the Lean kernel and installed dependencies are also
outside these theorems. Review changes to [the frozen baseline](spec_baseline.json)
alongside the exact propositions before accepting a new proof index.

## Parallel replay and local caching

```sh
braind verify check verification/verify.toml > /tmp/braind-check.json
braind verify freshness --receipt /tmp/braind-check.json --require-fresh
braind verify replay verification/verify.toml --jobs 8 --timings
braind verify replay verification/verify.toml --refresh
braind verify replay verification/verify.toml --jobs 1 --no-memoize
```

For a local edit loop, choose `check`. The result contains `profile` and
`receipt`. A hit sets `profile.reused_receipt` and returns the original
complete receipt without acquiring a slot or running extraction and proofs.
A miss runs replay and requires a fresh result, including all controls.
Use `replay` when a new proof run is required. CLI `--timings` writes phase
times in milliseconds to stderr. Both MCP tools always return
`{profile, receipt}`. Pass the inner receipt to MCP `freshness`. CLI `freshness`
accepts either format. Use `--require-fresh` to exit 1 on drift. Supply
`--symbol` (MCP `symbol`) with an exact Rust target to find the directly
bound claims, selected downstream claims and control hints. This graph is
incomplete and cannot authorize skipping checks.

By default both commands save the last successful audited receipt for each
repository and manifest in the private Unix directory
`<coord_dir>/audited-receipts-v1/`. Matching checks share a lock before
acquiring slots. A hit requires matching declared inputs, effective settings,
sanitized environment, replay policy and installed tools, plus a passing
freshness check. Rust projects include Charon, its driver, Aeneas and the
pinned compiler and library tree. File identity and change timestamps assume
a stable local installation. Keep the coordination directory private and
outside the checkout. Checks skip history for comparator runs or unavailable
fingerprints. Use `--no-memoize` for independent verification or any code
that can read undeclared inputs. A local cache trusts the user and cannot
establish the origin of a third party's proof.

A replay on CLI or MCP first runs the baseline and audit once. For kits
with named generated groups, independent handwritten proofs in the same
dependency layer can compile together. A layer starts only after all its
prerequisites have succeeded. The full audit waits for every layer.
Independent negative controls can then overlap. Each has
its own scratch directory, extraction, and ordered Lean modules. The embedded
ProofIndex helper is compiled once and copied privately within this replay.
On a shared pool Aeneas uses `-sequential` inside each worker. Each Lean process uses `-j1` and the configured per-process memory
limit. All controls must pass to emit the same complete receipt. When several
fail, the first failure in manifest order is reported.

`--jobs` sets a positive upper bound including the primary slot. By default
the runner uses spare slots from the same pool as other CLI and MCP replays.
Extra workers release their slots between jobs and yield to queued
primary requests. Set `max_concurrent_replays`
in `${XDG_STATE_HOME:-$HOME/.local/state}/braind-coord/coord.toml` (or the
configured coordination directory). The default is one, the maximum is 64,
and `--jobs` cannot exceed the available pool. Size it for simultaneous
Lean processes and competing builds. The similarly named setting in
`prove-rs.toml` only checks agreement with the host setting.

By default CLI and MCP reuse successful handwritten-module rejection
diagnostics under `<coord_dir>/negative-cache-v1/`. This assumes a trusted
local cache, a stable toolchain during a run, and deterministic proofs that
depend only on the declared inputs. The runner always captures inputs,
checks the baseline, runs Charon for Rust mutants and scans every newly
generated Lean module before compilation.
It binds each entry to the repository, shared manifest settings, source hashes, toolchain,
replay policy, limits, mutant and generated bytes. On a hit it rechecks
the saved Lean output and diagnostic expectation. A damaged entry triggers
a fresh run. Surviving mutants, infrastructure failures and audit-only
rejections are never cached. Replay never loads a prior receipt or
generated Lean from the cache. Unix file identities and change timestamps cover Lean and its
library trees, including the Lake search path. If the runner cannot inspect
those trees, it bypasses reuse. The runner treats every declared
source as a dependency. Each mutation is keyed separately, so adding or
editing one control preserves unrelated checks. This also covers reads of
declared files outside the Lean import graph.

For Braind's own kernel, `cargo test -p brain-verify --test kernel_integrity`
runs [rustc dependency discovery](https://doc.rust-lang.org/rustc/command-line-arguments.html#--emit-specifies-the-types-of-output-files-to-generate)
on the entry point and compares the files read to the manifest's Rust
inputs. This catches indirect inputs and stale registrations. Charon does
not produce a dependency file in the pinned extraction, so this is a
separate cross-check. [Lake build traces](https://lean-lang.org/doc/reference/4.36.0/Build-Tools-and-Distribution/Lake/)
can track a Lean build. A negative control also depends on the mutated
Rust, extracted definitions, diagnostic policy and expected rejection.

For a Rust mutant, a local trace maps the exact validated Charon LLBC,
Aeneas executable hash, translator arguments, generated filenames and
shared inputs to the previously scanned Lean digest. The trace can skip
translation only when that digest also identifies a valid rejection for
this mutant. A missing trace, changed module set or changed translator
forces fresh translation. An identical generated digest can still reuse
the Lean rejection. No LLBC, generated code or compiled library is saved
in the cache. This assumes a deterministic pinned translator and stable
tool installation. Replay always runs the full positive pipeline.

Use `--refresh` (MCP `refresh: true`) to invalidate and repopulate matching
entries, including translation traces. Use `--no-memoize` (`memoize: false`)
to bypass all persistent cache reads and writes. Add `--no-proof-reuse`
(`reuse_proofs: false`) to recompile each visited handwritten proof while
keeping generated reuse. Add `--no-partition`
(`partition_generated: false`) to compile the original generated files
in every worker. `--no-negatives` skips all controls, including hits.

CLI and MCP results carry `proof_evidence_refs` to cite as proof evidence.
They are listed only when the verdict is `proved` and every declared control
ran and was rejected. Otherwise the list is empty and
`proof_evidence_withheld` gives the reason, as after `--no-negatives`.

A control's `expect_substring` must occur within one rejection diagnostic.
A mutant that compiles but changes the audit index is rejected with one record
per difference, naming the theorem and the statement, axioms or selected
dependencies that changed. Unchanged entries of the index cannot satisfy it.

## Splitting Lean modules for faster replay

Review a handwritten file when it reaches **1,000 lines** or a positive
compile takes **10 seconds**. These are prompts for investigation. A slow
machine can trigger one, and a tightly connected family may belong together.
Also look at small files that run for nearly every control. Start with a
full cold profile at the same worker limit before and after the change.

```sh
braind verify replay verification/verify.toml --jobs 6 --no-memoize --timings \
  > receipt.json 2> replay.log
tail -1 replay.log | jq '.modules | to_entries | sort_by(-.value.negative_ms)'
braind verify freshness --receipt receipt.json --require-fresh
```

Ordinary CLI replay names files to review on stderr. With `--timings` the
last stderr line is the JSON profile. Both MCP calls and CLI `check` return
`profile.refactor_hint` when review is warranted. A receipt hit uses current
source lengths and the previous compile time when recorded. Only a fresh
run reports `profile.modules`. Each named manifest module reports `positive_ms` and the
number of controls that reached it (`negative_runs`) and failed there
(`negative_rejections`). The sum of their process times (`negative_ms`)
includes overlapping work. Compare `phase_ms.negatives` and `elapsed_ms`
for actual wall time, accounting for `phase_ms.slot_wait`. Cache hits have
no invented timings. Only handwritten sources have a line count and can
trigger `review_split`. These measurements never enter proof evidence.

### Choose a boundary by failure behavior

Draw the imports for two controls that should fail in different files.
If both paths still pass through the same expensive proof, move that proof
downstream or separate the shared definitions it uses. A useful starting
layout is a small base, sibling proof families, then composition and audit.
For example, a binding check should import the base directly. It should
need the witness proof only if it actually uses that proof.

The positive replay compiles every module and audits every obligation.
For a Rust control with an exact `expect_substring` of the form
`unapproved axiom sorryAx in Namespace.theorem`, Braind looks up the
submitted theorem's defining module and its transitive local imports in
the positive Lean environment. This handles helpers absent from the
selected theorem index and propositions defined in a different module.
It compiles the fresh generated modules, required helpers and this family
first. A moved module can stop the run only on an independently confirmed
proof failure in the requested owner with the **entire** expected error
record. An axiom report alone, an import failure or a timeout earns no
credit. Keep the axiom check beside the proof that fails.

If the family compiles, replay continues through deferred siblings and
the engine audit unless it encounters a rejection first. Unmapped or
generic expectations, Lean source mutations, changed generated module
sets and unusable graphs retain manifest order. As with any early stop,
there is no claim that unvisited siblings would have compiled against the
mutant. Even a file outside the target's imports can depend on the changed
generated definitions. A successful prior proof cannot establish a rejection.
`profile.deferred_module_builds` counts earlier siblings bypassed by actual
checked rejections in this run. A cache hit contributes zero.

### Reuse unchanged generated definitions

Start at the output of Aeneas. A one-line Rust edit can change type
declarations, helper bodies and source locations throughout the extraction.
On a cold replay each mutant still goes through Charon and Aeneas in its
own directory. Braind scans the complete output and keeps the original
extraction digest for the receipt. Do not edit or commit generated files.

For audited Rust-only controls, [the partitioner](../crates/brain-verify/src/engine/partition.rs)
recognizes a single flat Aeneas module with at least 64 KiB before
the first loop. It keeps declarations in order and groups independent
functions at audited entry points, targeting at least 15 KiB per group.
The original module name contains the final range and by default re-exports
the other groups. Each group must
compile with its declared imports alone. An unrecognized positive layout
uses whole modules. Once partitioned, a missing boundary, changed file set
or failed generated build stops replay without awarding rejection credit.

The positive build captures generated artifacts in memory before any
handwritten code runs. A worker gets a private copy only if the wrapped
source, module name, import list and every generated prerequisite match.
This includes options, comments and source positions. Braind rebuilds changed
modules and their transitive importers. Changes to the shared prelude invalidate
the whole graph. The compiler and Aeneas library are fixed for the replay.
No compiled module crosses a replay boundary. The kernel audit still
checks that each Rust target originates in the generated modules.

Look for `generated_imports` in `profile.modules` to see these direct edges.
Compare `negative_runs` with `negative_reuses` for each unit. Neither count
includes a cached rejection. Sum `negative_ms` to measure compiler work
across units. Parallel intervals overlap, so measure `elapsed_ms` separately.
Use the same snapshot and worker limit for both cold runs, adding
`--no-partition` to one. Require the same complete receipt. Avoid making
one file per function without measuring Lean startup and import costs.

For example, with Aeneas `b89ab1e`, the built-in `-split-files` option
left 253,070 bytes of the 262,855-byte CAD extraction together in
`Funs.lean`. The `-emit-json` inventory maps functions to Rust locations
and Lean files. It does not describe the complete Lean import graph.
Use the actual generated bytes and compiler-checked imports for invalidation.

### Keep the shared proof base independent of the generated root

Start with the most frequently rebuilt prerequisites. If the base imports
the entire generated kernel, a change to any re-exported function invalidates
every proof that imports the base. Splitting a 1,000-line proof into two
files will not remove that dependency. Give the shared types and independent
function groups stable names, then import only what each family needs.

For a flat, audited Rust kit with Rust-only mutants, add a list like this
inside `[rust_extract]`. The first entry names the shared prelude. Each
`through` marks the last emitted definition in a contiguous group,
relative to the Rust crate namespace. The original module comes first
in `[[lean_modules]]` and retains the final range.

```toml
lean_partitions = [
  { module = "KernelShared" },
  { module = "KernelAxes", through = "kernel.check_axis" },
  { module = "KernelWitness", through = "kernel.check_witness" },
  { module = "KernelCases", through = "kernel.evaluate_case", imports = ["KernelAxes", "KernelWitness"] },
]
```

Use the definition names and order emitted for your own crate. Every
group after the prelude imports it implicitly. List each additional
prerequisite once in `imports`. Only previously declared groups are valid.
Lean checks the generated source with exactly those imports. A missing
dependency that prevents compilation fails replay before a control can
earn credit. A changed axis invalidates the case group and the root,
while the independent witness group remains reusable if its bytes match.

### Narrow the last generated range

By default the root imports every group. A change anywhere invalidates
it, even if its final definitions use only common types. To narrow the
root explicitly, set `lean_root_imports` inside `[rust_extract]` alongside
`lean_partitions`. For example, use `lean_root_imports = ["KernelCases"]`
if the remaining definitions call only that group. Use
`lean_root_imports = []` when the prelude suffices. List each named group
once and omit the implicit prelude. Update proofs that previously relied
on the root to re-export their inputs. Import those groups directly.

This setting changes the compiler's actual imports. It cannot exempt a
module from verification. A missing dependency fails the build. Every
generated range must compile or match a private positive artifact before
any proof failure counts. Root reuse requires identical bytes and clean
transitive imports, even when the failing proof never imports the root.
The engine's audit imports all named groups explicitly for these kits.
With `--no-partition` the original whole extraction supplies every name.

Check which helper the mutant actually breaks before moving it. In CAD,
mutants change both directions of the reciprocity check. Keep the two
affected loops with the exactness theorem so its local axiom check runs.
Move stable lookups to a prerequisite and give installation revisions
their own proof. For cases, keep the extra-axis and witness loops with
the theorem that reports their failure. A join-only change should leave
the whole case proof reusable.

### Choose generated boundaries from cold runs

1. Check for incidental changes first. Aeneas records Rust spans in
   declaration comments. In CAD, deleting a guard shifted a later case
   loop from lines 1216–1230 to 1215–1229. Two comments forced both
   `KernelCaseInputs` and its proof to rebuild. When authoring a deletion,
   leaving the removed line blank can preserve the later spans. For an
   existing control compare the old and new extracted programs, including
   all definitions, and require the same independent theorem-specific
   failure. Line-sensitive Rust can change behavior. Keep every byte,
   including locations, in the verifier's equality checks.
2. Compare each cold mutant's raw Aeneas output with the positive output
   in disposable directories. Record the **set of controls** that change
   each contiguous declaration range. Include the sets for every imported
   group, in emission order. Equal `negative_runs` counts can describe
   completely disjoint sets. Cross-check the predicted counts against the
   actual profile. Use this analysis only to choose manifest boundaries.
3. Combine adjacent ranges when they repeatedly rebuild together and have
   similar consumers. Two ranges rebuilt by the same four controls can
   save four compiler starts. Recompute the union of imports and the cost
   of each downstream proof first. A stable lookup between two changing
   ranges may justify a separate module even when it is tiny.
4. Run paired cold replays with the same pinned tools, worker budget and
   controls. Count generated and handwritten compilations separately. Sum
   `negative_ms` within each family, then check elapsed and CPU time. Keep
   the full generated root, positive audit and every target rejection.
   The original extraction and the obligation statements must still agree.

### Keep handwritten imports narrow

For example, `CoverageBase` imports only `KernelShared`. The execution
witness family imports `CoverageBase` and `KernelWitness`. The integral
witness proof also needs the axes and downstream functions, so put it
in its own file. Keep box feasibility separate from the coupled witness,
and put the published-point proof downstream of the coupled witness.
Move only the shared lemmas across visibility boundaries. Do not make
the shared base import the downstream families.

Declaring these names opts into isolated proof compilation. Use flat
modules with `emit_olean` enabled, no comparator and no reads of other
files from proof code. Braind asks Lean for the direct imports using
`lean --deps`. For scheduling only, empty directories let Lean locate
module names before any handwritten object exists. Braind removes those
directories and resolves the imports again against the real objects
before compiling each proof. A mismatch stops replay.
It stages each proof in a fresh directory with just its source,
pin and compiled local import closure, and uses the fixed backend path.
It compares the local edges with the actual headers in the positive
audit. Unknown edges disable reuse or stop the build. This assumes trusted
deterministic proof code and a stable toolchain. It does not sandbox
arbitrary Lean metaprograms against the host.

For an exact named Rust control, the verifier reruns the theorem owner.
It privately copies a prerequisite from this audited run only when the
proof source and every transitive local input are unchanged. A rebuild
invalidates all importers, even when their own text is identical. A reused
module cannot earn rejection credit. Generic controls and missing owners
run fresh. The original extraction remains the receipt input. In
`--no-partition` mode the named imports re-export the whole original module.

Check `profile.modules` for `proof_imports`, `negative_runs`,
`negative_reuses` and `negative_rejections`. Compare complete cold runs
with and without `--no-proof-reuse` at the same worker limit. Require the
same receipt for both modes on identical inputs. A source refactor changes
the receipt, so also compare the old and new specifications, declarations,
claims, selected dependencies, axioms, extraction and controls.

### Diagnose before splitting

| Observation | Next check |
|---|---|
| A small file has high cumulative `negative_ms` | Look for a broad import shared by many families. Keep only common definitions in the base. |
| One declaration dominates positive time | Temporarily enable `set_option profiler true` in a scratch copy, inspect the slow elaboration or tactic, then remove the option. Splitting the file preserves the cost of that declaration. |
| Every family needs the same expensive lemmas | Compare with a single module. Each extra Lean process pays startup and import costs. |
| The positive audit or generated module dominates | Measure it separately. Splitting handwritten proofs cannot remove extraction or the full positive audit. |

[Lean compiles a source file as a unit](https://lean-lang.org/doc/reference/4.36.0/Source-Files-and-Modules/).
For projects already using Mathlib, follow its [import guidance](https://mathlib.org/contribute/style.html)
and try `#min_imports` and `#norm_imports` in a scratch copy.
With [ImportGraph](https://github.com/leanprover-community/import-graph)
installed, run `lake build` and `lake exe graph --to MyModule graph.html`
to see which paths reach a family. Use the [Mathlib profiling guide](https://leanprover-community.github.io/extras/speedup.html)
for slow declarations. These tools are optional for authoring. Keep the
pinned Aeneas replay environment and reviewed inputs unchanged.
[Lake traces](https://lean-lang.org/doc/reference/4.36.0/Build-Tools-and-Distribution/Lake/)
track module inputs, including source, imports and plugins. A valid mutant
also requires its own extraction, diagnostic checks and expected rejection.

### Validate the new layout

For example, the [CAD coverage kit](https://github.com/czakian/cad-mcp/tree/f3c34ada85a8042ca369bf26391686d1541f151b/verification/functional-coverage)
has 46 controls. Walking the manifest from the start required 237 handwritten
module builds across the controls. Building each named theorem's prerequisites
first required 134. The coupled family ran 10 times instead of 28, and the
witness family ran 18 times instead of 40. All 46 controls still compiled
the whole generated kernel and the common base in that comparison.

Keeping the 134 handwritten builds fixed, the generated partitioner
produced five units. The prelude was unchanged for all 46 controls. The
three independent groups rebuilt 9, 9 and 11 times. The importing root
rebuilt 46 times. That gave 75 smaller builds and 155 private copies.
Both modes produced the same 32-claim receipt, `ad6972d8934c`.

| CAD cold replay, 46 controls | Whole generated module | Five generated modules |
| --- | ---: | ---: |
| Positive generated compilation | 10.4 s | 17.5 s |
| Cumulative generated compilation across controls | 427.3 s | 215.4 s |
| Total CPU time | 1,918.8 s | 1,767.0 s |
| Wall time | 643.4 s | 586.5 s |

These two runs started together with the same release binary, four workers
each and persistent caches disabled. Other replays borrowed slots unevenly.
Treat the elapsed times as observations on a shared host. For this kit,
the extra positive startup cost paid off across the controls. Handwritten
compilation still took 1,108 cumulative seconds in the partitioned run.

The next comparison used the narrower imports above and separated the
integral, bounds, box and published-point proofs. Both runs used that
same new layout, four workers each, a single release build and disabled
persistent caches. Only `reuse_proofs` differed. The runs overlapped on
the shared host. Their complete receipts were byte-identical
(`2d6f2f9a623b`, 32 claims and 46 rejected controls).

| CAD cold replay, 46 controls | Rebuild prerequisites | Reuse prerequisites |
| --- | ---: | ---: |
| Handwritten builds across controls | 146 | 56 |
| Cumulative handwritten compilation across controls | 763.8 s | 412.8 s |
| Positive Lean and audit | 93.7 s | 94.0 s |
| Negative controls | 349.8 s | 272.2 s |
| Total CPU time | 1,470.3 s | 1,143.2 s |
| Wall time | 452.7 s | 375.1 s |

Of 90 avoided builds, 46 came from `CoverageBase` alone. The witness
proof rebuilt 5 of 18 times and the coupled proof 4 of 8. The graph
explains the savings. All 46 targets still failed in freshly compiled
modules. Cumulative module times overlap across workers. Use wall time
to measure elapsed cost and the counts to check invalidation.

The next split isolated case inputs, join lookups and installation
revisions. Four join-only controls could reuse the entire case proof.
In a first pair with serial positive builds, cumulative handwritten
compilation fell by 19.9%, but the full replay rose from 471.9 to
497.8 seconds. Generating smaller modules added compiler starts.

With independent positive proofs scheduled together, a second pair
compared the published release (`1c26ec2`, old layout) with the new
release and layout. Both used four workers per replay, Lean 4.36.0,
the same machine and no persistent caching. Each layout reproduced
its own complete receipt byte for byte across the two experiments.
The new receipt is `e7d301edeba0`. The original extraction, spec,
claims, dependencies, axioms and all 46 controls matched.

| CAD cold replay, 46 controls | Published | New release |
| --- | ---: | ---: |
| Positive Lean and audit | 129.5 s | 86.2 s |
| Cumulative handwritten compilation across controls | 561.9 s | 445.1 s |
| Cumulative generated compilation across controls | 289.8 s | 405.2 s |
| Generated builds across controls | 75 | 148 |
| Negative controls | 356.2 s | 361.7 s |
| Total CPU time | 1,405.9 s | 1,425.1 s |
| Wall time | 497.4 s | 460.3 s |

The 7.5% elapsed saving came from the positive phase. CPU time rose
1.4%. The runs overlapped on a busy host. Retain the build counts as
a regression check and repeat the timings locally before splitting
other families. Review generated groups that often rebuild together
before adding more boundaries.

CAD then tested those boundaries against the controls' exact generated
bytes. Four of the five controls rebuilding the reciprocal checks also
rebuilt revision checks. The apparent overlap included line shifts. A
first regrouping with identical replacements reduced 148 generated
builds to 134 and 414.6 seconds to 399.1. After preserving the Rust line
count in seven replacements, the best boundaries changed. The final
layout keeps reciprocal and revision checks together, isolates stable
axis bounds and witness helpers, and separates the discrete, box and
coupled paths. All seven reflowed mutants had identical unoptimized MIR
and changed only source positions in Aeneas comments.

In the final paired run, four workers per replay with persistent caching
disabled rebuilt 108 generated modules across 46 controls, down from
148. Cumulative generated time in the controls fell from 259.5 to
194.3 seconds. The 15 generated units cost 7.0 additional seconds on the
positive pass compared with 12. All 46 controls rebuilt just their own
handwritten rejection target. Elapsed time fell from 359.8 to 344.5
seconds and CPU time fell 6.0%. The host was shared. Compare each pair
against its own baseline. Replaying all controls with `--no-partition`
and `--no-proof-reuse` reproduced the complete 32-claim receipt
(`4c2146a4ba42`) byte for byte.

The CAD root originally combined join and aggregate evaluation and imported
every group. Moving joins to `KernelJoins` and giving the aggregate root
only the prelude reduced root builds from 46 to four. Count the new module
too. The four join controls and 20 changes to its case dependencies required
24 builds. Across all controls, total generated builds fell from 108 to 90
and cumulative generated time from 278.1 to 210.7 seconds. In this paired
four-worker cold comparison, elapsed time fell from 388.2 to 378.2 seconds,
and CPU time fell 3.7%. All 46 mutants and all proof bodies were unchanged.
The updated manifest and one handwritten import changed the receipt to
`44a6db90f9fa`.

In this repository, [FoldVerify](FoldVerify.lean) and
[ClassifyVerify](ClassifyVerify.lean) cover nine controls between them.
[DecideVerify](DecideVerify.lean) keeps the quota, consensus, signal pooling,
ordering and freshness proofs together. [TriageVerify](TriageVerify.lean)
imports two shared cast lemmas from it and proves scoring and its bounds.
Only the two scoring mutants reach that module. [Audit](Audit.lean) still
imports the entire graph.

1. Group each kernel's propositions, supporting lemmas, exactness and
   totality proofs together. Put genuinely shared definitions in a small
   base. Keep helpers private where possible. Import only prerequisites
   and put composition proofs downstream. A final import module can
   preserve the public namespace and the complete axiom check.
2. List all handwritten files and the audit in `copy_sources`. Order
   `[[lean_modules]]` by dependencies with generated definitions first.
   For controls without an exact target, try siblings with the most
   rejections per second first.
   Keep the audit in `[audit]`. Point each `expected_prop_module` at the
   actual defining module. Keep names, specs and the reviewed index stable.
   Follow [Lean's module and import rules](https://lean-lang.org/doc/reference/4.36.0/Source-Files-and-Modules/).
3. Keep diagnostic checks beside the proofs that fail. A later module
   cannot import a failed predecessor. Preserve the original controls,
   expected messages, axiom policy and full final audit. Never manually
   transfer proof objects between workers or commit generated artifacts.
4. Compare claims, selected dependencies, axioms, specs and every control
   with the baseline. Expect new hashes for moved sources and their
   bindings. Publish a single complete, fresh receipt and update its
   consumers. A positive-only run helps debug imports but cannot validate
   the split.

## Replay and review

[The Rust driver](../crates/brain-verify/src/engine.rs) copies a closed list of source inputs into a fresh directory. [kernels.rs](kernels.rs) imports the production modules by path using the workspace's Rust 2021 edition. Charon exports a single crate. The driver checks its JSON, crate identity and error flag before Aeneas runs. Generated Lean is never patched or reused between runs.

[Audit.lean](Audit.lean) reuses the client's [proof indexer](../clients/lean4/example/ProofIndex.lean). It requires theorem declarations and permits only `propext`, `Classical.choice` and `Quot.sound` in the transitive axiom set. Warnings fail the build. The driver compares the Lean version, statements, selected dependency edges and axioms to the reviewed [index](index.json). A changed index needs human review alongside the definitions and assumptions behind each name. The printed statements omit definition bodies and the selected edges omit some dependencies. Git versions all inputs together.

Rerun the replay and test commands after changes to the kernels, adapters, ordering, normalization, skip policy, quota ceilings, triage scoring, signal pooling, obligation precedence, freshness checks or proof inputs. Review the surrounding Rust as well as the proofs. [verify.toml](verify.toml) declares the same closed input set for `brain-verify` (`brain-verify/manifest@2`, **37** claims) along with **25** automated negative-control mutants, each required to fail with an affirmative Lean proof rejection during replay. Every kernel has at least one. For example, the mutants return the old position after a successful advance, omit the page lookahead increment, keep the last dot product instead of the maximum in the inner score loop, and move a probability of exactly one half out of the `true` side of consensus.
