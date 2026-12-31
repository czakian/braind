//! Deterministic negative-control and baseline decisions, extracted via
//! verification/kernels.rs. The adapters supply per-record substring facts,
//! decoded severity, path identity, and map/digest comparisons. Nested borrowed
//! strings cannot be iterated by the pinned Aeneas. Pin the tables separately
//! and quantify over *all* Boolean match vectors, including empty ones.
use super::fold_kernel::count_true;

pub const VETO: &[&str] = &[
    "(deterministic) timeout",
    "maxheartbeats",
    "maximum recursion depth",
    "deep recursion",
    "out of memory",
    // Kernel resource exhaustion. Its depth limit is covered by "deep recursion".
    "excessive memory consumption",
    "(kernel) deterministic timeout",
    "(kernel) interrupted",
    "unknown module prefix",
    "unknown identifier",
    "lean.unknownidentifier",
    "unknown constant",
    "lean.unknownconstant",
    "unknown namespace",
    "failed to read file",
    "cannot open file",
    "unknown package",
    "bad import",
    "internal exception",
    "no such file or directory",
    "error code:",
    "permission denied",
    "unexpected token",
    "unexpected end of input",
    "expected token",
    "expected command",
    "unterminated ",
    "unknown option",
    "panicked at ",
    "kernel panic",
    "internal panic",
    "segmentation fault",
];

pub const STRUCTURED: &[&[&str]] = &[
    &["Function expected at", "but this term has type"],
    &["Tactic `decide` proved that the proposition", "is false"],
    &["Type mismatch", "has type", "but is expected to have type"],
    &["Application type mismatch", "in the application"],
    &["failed to synthesize", "type class"],
    &["omega could not prove", "goal"],
    &[
        "scalar_tac failed to prove the goal below.",
        "Note that scalar_tac is almost equivalent to:",
        "scalar_tac_preprocess; omega",
        "Goal: ",
    ],
    &["Invalid alternative", "Expected"],
    &[
        "'change' tactic failed, pattern",
        "is not definitionally equal to target",
    ],
    &["Not a definitional equality", "right-hand side"],
];

pub const ATOMIC: &[&str] = &[
    "declaration uses 'sorry'",
    "declaration uses `sorry`",
    "`simp` made no progress",
    "No goals to be solved",
];

/// Kernel type-checking errors, matched as message prefixes. Resource
/// failures, name collisions and free-form kernel exceptions refute no proof,
/// so an unlisted kernel message earns no credit.
pub const KERNEL: &[&str] = &[
    "(kernel) declaration type mismatch",
    "(kernel) declaration has metavariables",
    "(kernel) declaration has free variables",
    "(kernel) function expected",
    "(kernel) type expected",
    "(kernel) let-declaration type mismatch",
    "(kernel) type mismatch at",
    "(kernel) application type mismatch",
    "(kernel) invalid projection",
    "(kernel) type of theorem ",
];

pub const ENGINE: &[&str] = &["obligation ", "unapproved axiom", "expected a theorem, got"];

pub const TACTIC: &[&[&str]] = &[&["tactic `", "failed"], &["tactic '", "failed"]];

pub const MISSING: &[&str] = &["object file", "does not exist"];

pub const PANIC: &str = "PANIC at ";
pub const GOALS: &str = "unsolved goals";
// Aeneas emits invalid Lean string escapes for non-ASCII literals.
pub const TURNSTILE: &[u8] = b"\xe2\x8a\xa2";

pub fn any(matches: &[bool]) -> bool {
    count_true(matches) != 0
}

pub fn all(matches: &[bool]) -> bool {
    count_true(matches) == matches.len()
}

pub fn affirmative(
    structured: bool,
    atomic: bool,
    engine: bool,
    audit: bool,
    tactic: bool,
    goals: bool,
    turnstile: bool,
) -> bool {
    structured || atomic || (engine && audit) || tactic || (goals && turnstile)
}

/// Return (admissible, independent rejection, searchable for expectations).
/// Ancillary messages give no credit. A declared sorryAx report may identify
/// the affected theorem, but it cannot establish the rejection on its own.
pub fn classify(
    veto: bool,
    origin: bool,
    shape: bool,
    ancillary: bool,
    declared_sorry: bool,
) -> (bool, bool, bool) {
    let proof = origin && shape;
    let secondary = ancillary || declared_sorry;
    (
        !veto && (proof || secondary),
        !veto && proof && !secondary,
        !veto && !ancillary && (proof || declared_sorry),
    )
}

/// Given admissible records, require independent evidence and reject
/// exhaustiveness fallout without a corresponding invalid branch.
pub fn accept_records(independent: &[bool], missing_unit: bool, rejected_branch: bool) -> bool {
    any(independent) && (!missing_unit || rejected_branch)
}

/// Additional gate on already-classified rejections. If the stable partition
/// moved a module ahead of earlier siblings, require the exact named witness.
pub fn scheduled_rejection(step: usize, module: usize, owner: usize, exact: bool) -> bool {
    step >= module || (module == owner && exact)
}

/// The two outputs distinguish successful compilation from a candidate rejection.
/// All other outcomes (including signal, timeout and incomplete output) fail closed.
pub fn process(clean: bool, success: bool, exit_one: bool) -> (bool, bool) {
    (clean && success, clean && !success && exit_one)
}

pub fn blind_spot(
    changed: bool,
    added: bool,
    removed: bool,
    reordered: bool,
    same_bytes: bool,
) -> bool {
    !changed && !added && !removed && !reordered && !same_bytes
}

pub fn baseline_clean(
    changed: bool,
    added: bool,
    removed: bool,
    missing: bool,
    reordered: bool,
    blind: bool,
) -> bool {
    !changed && !added && !removed && !missing && !reordered && !blind
}

/// Bound workers by the caller's budget, host capacity, and available work.
/// Actual concurrency additionally requires one live guard per worker.
pub fn worker_limit(jobs: usize, slots: usize, controls: usize) -> usize {
    let cap = if jobs < slots { jobs } else { slots };
    if controls < cap {
        controls
    } else {
        cap
    }
}
