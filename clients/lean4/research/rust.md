---
title: "Prove Rust through Charon and Aeneas, Kani or Verus"
kind: insight
tags: ["lean4", "rust"]
summary: "For a pure safe Rust function, pin the compiler, Charon, Aeneas and Lean support library together. Regenerate LLBC with the Aeneas preset and import generated definitions without hand edits. Prove successful Result, failure conditions and machine-width bounds. A mutable borrow also needs a backward function theorem for every replacement, as in list_nth_mut1. Kani checks finite Rust harnesses with unwinding assertions. Verus supports annotated Rust via vstd and Z3. Audit external bodies and assumptions. A checked translation still relies on correspondence of compiler, extractors, external models and deployed build."
---

# Rust verification and Lean 4

## Extract a bounded Rust core

Aeneas offers a working route from existing Rust to Lean definitions. Charon extracts simplified MIR into LLBC, then Aeneas functionalizes that representation. Start with `charon cargo --preset=aeneas`, followed by `aeneas -backend lean crate.llbc -split-files -dest proofs`. Pin the Aeneas revision, its compatible Charon revision, the Rust compiler and the Lean backend toolchain. Add the backend as a Lake dependency. Its support library supplies scalar and collection models, specification lemmas and tactics. The supported target is a subset of safe, sequential Rust. Unsafe code and concurrency remain outside the documented functionalization target, and some nested loop control flow and generic instantiations involving mutable references are unsupported. [Aeneas usage, support library and limitations](https://github.com/AeneasVerif/aeneas#usage)

Treat source-to-model correspondence as a separate trust obligation. Lean checks statements about extracted definitions. Deployment additionally relies on the compiler, extraction pipeline and correspondence of handwritten external models to their Rust implementations. Record source hashes, extraction options and every opaque dependency. Charon describes itself as beta software with planned breaking API changes, so regeneration compatibility needs checking before expanding a verification effort. [Charon extraction interface and status](https://github.com/AeneasVerif/charon#limitations)

## Reuse the mutable-borrow proof pattern

The upstream Lean tutorial contains an actual proof for `list_nth_mut1`, a Rust function returning a mutable reference into a custom linked list. Its specification requires `i.val < l.toList.length`. It proves that the returned value equals the indexed element and that, for every replacement `x'`, applying the generated backward function produces `l.toList.set i.val x'`. For a list containing `a, b` and index one, the result therefore reads `b`, and writing `c` reconstructs the list containing `a, c`.

Follow the supplied proof structure. Define a mathematical view such as `CList.toList`, unfold the generated wrapper and loop, split branches, apply `step` at monadic calls, and discharge list facts with `simp_lists`. Specifications involving returned borrows must describe the backward function as well as the immediate value. Proving only the read would leave the update behavior unspecified.

The empty list at index zero is a counterexample to removing the bounds premise. The generated implementation reaches its panic case, so an unconditional successful-result theorem would be false. Preserve failure and machine-integer bounds in the specification. These are upstream Lean artifacts, although this research pass inspected them without rebuilding them. [Complete mutable-indexing proofs importing generated code](https://github.com/AeneasVerif/aeneas/blob/main/tests/lean/Tutorial/Solutions.lean)

## Choose tools and deployment boundaries

Kani is useful for checking an existing Rust function over a finite input domain. Its tutorial uses a `#[cfg(kani)]` proof harness, `kani::any`, assumptions and an unwind bound. The worked counterexample initializes a prefix with `0..=length` and writes outside the buffer when the requested length equals its capacity. Insufficient unwinding produces a failed unwinding assertion and undetermined checks. Require those assertions to pass, retain the input-size restriction with the result, and avoid interpreting a bounded buffer proof as an arbitrary-length theorem. Kani results use a different verification path from Lean proofs. [Kani loop bounds and off-by-one example](https://model-checking.github.io/kani/tutorial-loop-unwinding.html)

Verus suits Rust code developed with specifications, invariants and proof functions. It generates verification conditions for Z3 and supports a selected Rust subset. Its documentation explicitly excludes verification of Verus itself and the Rust/LLVM compilers. [Verus verification model and scope](https://verus-lang.github.io/verus/guide/overview.html) Its `vstd` library provides proof utilities alongside executable functionality with specifications, so classify each imported item by its actual role. A proof library dependency does not itself certify ordinary service code. [Verus standard library](https://verus-lang.github.io/verus/verusdoc/vstd/) Audit `assume`, axioms and external specifications. `external_body` trusts a specification without checking the body, and current `--no-cheating` mode confines such assumptions to explicitly trusted code. [Verus trusted components](https://verus-lang.github.io/verus/guide/tcb.html)

For engineering verification, the proposed transfer is to isolate deterministic arithmetic, certificate validation or dependency invariants in a small Rust core and verify that core offline. Keep ordinary service orchestration around a documented interface. Separately verify input parsing and applicability conditions. A proof of a calculation does not establish measurement accuracy, CAD fidelity, operating-system behavior or physical acceptance.
