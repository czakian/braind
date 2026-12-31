//! Out-of-band Rust compiler-IR extraction (`Pass A`: metadata + clippy +
//! doc/IO scan, `Pass B`: Charon LLBC reachable-body walk + bounded
//! `pretty-print` + `aeneas -backend lean` dry-run, `Pass C`: `-O0` MIR vs
//! `-O2` LLVM-IR check-site provenance).
//!
//! Raw `.llbc`, `.mir`, and `.ll` files are parsed strictly in Rust inside an
//! ephemeral `$TMPDIR` scratch directory and deleted on drop — never streamed
//! into the System-2 agent's context window.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::engine::DEFAULT_AENEAS_PIN;
use crate::error::{Result, VerifyError};
use crate::exec_boundary::{
    execute_trusted_repo_tool, read_bounded_file, resolve_user_tool, validate_package_name,
    validate_rust_symbol, validate_trusted_repo_root, MAX_ARTIFACT_BYTES, MAX_TOOL_OUTPUT_BYTES,
};
use crate::prove_rs_config::ProveRsConfig;

pub const MAX_PRETTY_LLBC_BYTES: usize = 8 * 1024;

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CompileConfig {
    pub profile: String,
    pub target_triple: Option<String>,
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_features: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub effective_features_known: bool,
    pub overflow_checks: bool,
    pub opt_level_mir: String,
    pub opt_level_llvm: String,
    pub codegen_units: u32,
    pub rustc_version: Option<String>,
    pub charon_version: Option<String>,
    pub aeneas_version: Option<String>,
    pub aeneas_pin: String,
    pub monomorphized_instance: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    /// Constructed ONLY after a complete reachable call-graph walk with zero
    /// blockers AND a clean `aeneas -backend lean` extraction dry-run.
    SupportedConfirmed,
    Blocked,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpaqueKind {
    ModeledPrimitive,
    ExplicitAssumption,
    UnresolvedExternal,
    UnsafeStdPrimitive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReachableOpaque {
    pub symbol: String,
    pub kind: OpaqueKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LlvmSymbolState {
    Emitted,
    InlinedOnly,
    Ambiguous,
    NotFound,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckSiteProvenance {
    TargetMirAssert,
    AttributedInlineSite,
    UnattributedCallerPanic,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncompleteReason {
    PassCSkipped,
    PassCFailed { detail: String },
    MirSymbolNotFound,
    MirBodyUnclosed,
    LlvmSymbolInlinedOnly,
    LlvmSymbolNotFound,
    LlbcMissing,
    SymbolNotFoundInLlbc,
    AmbiguousSymbol { candidates: Vec<String> },
    AmbiguousMonomorphization,
    TargetSliceOnly,
    KaniListFailed { detail: String },
    UnresolvedDynamicCall,
    /// Calls or drops whose panic sites the MIR census does not include.
    UnanalyzedCallee { callees: Vec<String> },
    /// The item can have callers the in-crate direct-call count does not see:
    /// it is visible outside the crate, exported, or taken as a function value.
    UncountedCallersPossible { lower_bound: u32 },
    AeneasDryRunFailed { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum Obs<T> {
    Complete(T),
    Incomplete { reason: IncompleteReason },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckKindCounts {
    pub div_by_zero: u32,
    pub overflow: u32,
    pub bounds: u32,
    pub explicit_panic: u32,
    pub unwrap_or_expect: u32,
    pub other: u32,
}

/// Overflow-safe fieldwise non-zero predicate.
pub fn has_any_check(c: &CheckKindCounts) -> bool {
    c.div_by_zero != 0
        || c.overflow != 0
        || c.bounds != 0
        || c.explicit_panic != 0
        || c.unwrap_or_expect != 0
        || c.other != 0
}

/// Display-only total check count widening every field to `u64` before summing.
pub fn check_count_u64(c: &CheckKindCounts) -> u64 {
    (c.div_by_zero as u64)
        + (c.overflow as u64)
        + (c.bounds as u64)
        + (c.explicit_panic as u64)
        + (c.unwrap_or_expect as u64)
        + (c.other as u64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CheckEvidence {
    /// Source/MIR safety sites of the target and of the local functions it calls
    /// — always preserved even when `opt_elision_complete == false`.
    pub known_mir_and_attributed: CheckKindCounts,
    /// Positively attributed panic calls surviving `-O2` LLVM-IR (distinct from known MIR sites).
    pub surviving_opt_checks: CheckKindCounts,
    /// Unattributed caller panic count stored separately; never inflates `known_mir_and_attributed`.
    pub unattributed_caller_panics: u32,
    pub mir_complete: bool,
    pub opt_elision_complete: bool,
    pub llvm_symbol_state: LlvmSymbolState,
    pub incomplete_reasons: Vec<IncompleteReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LoopFacts {
    pub has_loops: bool,
    pub is_recursive: bool,
    pub in_mutual_rec_scc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClippyHazard {
    pub lint: String,
    pub message: String,
    pub span_file: Option<String>,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RustIrOptions {
    pub package: Option<String>,
    pub features: Vec<String>,
    pub run_clippy: bool,
    pub run_pass_c: bool,
    pub run_kani_list: bool,
    pub timeout_secs: Option<u64>,
    pub crate_lib_or_bin: Option<String>,
    pub source_file_hint: Option<PathBuf>,
}

impl Default for RustIrOptions {
    fn default() -> Self {
        Self {
            package: None,
            features: Vec::new(),
            run_clippy: true,
            run_pass_c: true,
            run_kani_list: false,
            timeout_secs: None,
            crate_lib_or_bin: None,
            source_file_hint: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RustIrReport {
    pub schema: String,
    pub repo_root: String,
    pub package: String,
    pub symbol: String,
    pub compile_config: CompileConfig,
    pub coverage: CoverageState,
    pub coverage_reasons: Vec<String>,
    pub reachable_opaques: Vec<ReachableOpaque>,
    pub has_unsafe_sig: bool,
    pub has_unsafe_body: bool,
    pub has_dyn_dispatch: bool,
    pub has_interior_mut: bool,
    pub loop_obs: Obs<LoopFacts>,
    pub fan_in_obs: Obs<u32>,
    pub checks: CheckEvidence,
    pub has_safety_doc: bool,
    pub safety_doc_excerpt: Option<String>,
    pub has_panics_doc: bool,
    pub panics_doc_excerpt: Option<String>,
    pub has_io_or_async: bool,
    pub clippy_hazards: Vec<ClippyHazard>,
    pub pretty_llbc: String,
    pub pretty_llbc_truncated: bool,
    pub raw_llbc_bytes: u64,
    pub kani_harnesses: Vec<String>,
    pub target_source_excerpt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crate_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_source_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_source_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_impl_digest: Option<String>,
}

const MAX_REPORTED_CALLEES: usize = 16;

const HAZARD_LINTS: &[&str] = &[
    "clippy::arithmetic_side_effects",
    "clippy::indexing_slicing",
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
    "clippy::infinite_loop",
    "clippy::cast_possible_truncation",
    "clippy::cast_sign_loss",
    "clippy::float_arithmetic",
    "clippy::undocumented_unsafe_blocks",
    "clippy::missing_safety_doc",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSelection {
    Lib,
    Bin(String),
}

impl TargetSelection {
    pub fn cargo_args(&self) -> Vec<String> {
        match self {
            Self::Lib => vec!["--lib".to_string()],
            Self::Bin(name) => vec!["--bin".to_string(), name.clone()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCargoTarget {
    pub pkg_name: String,
    pub crate_ident: String,
    pub manifest_path: PathBuf,
    pub pkg_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub target: TargetSelection,
    pub src_path: PathBuf,
}

/// Query Cargo's resolved feature set for the selected package using
/// `cargo tree -e normal --depth 0 -f '{f}'`. Handles workspace-qualified
/// selectors (`pkg/feat`), dependency features, and defaults identically to
/// Cargo builds. Returns `(explicit_sorted_dedup, false)` if Cargo fails.
#[allow(clippy::too_many_arguments)]
fn query_cargo_effective_features(
    canon_root: &Path,
    cfg: &ProveRsConfig,
    cargo_bin: &Path,
    resolved: &ResolvedCargoTarget,
    explicit: &[String],
    base_envs: &[(&str, &str)],
    timeout_secs: u64,
) -> (Vec<String>, bool) {
    let has_lock = resolved.workspace_root.join("Cargo.lock").is_file();
    let run_tree = |offline: bool| {
        let mut args = vec![
            "tree".to_string(),
            "--manifest-path".to_string(),
            resolved.manifest_path.display().to_string(),
            "--package".to_string(),
            resolved.pkg_name.clone(),
            "-e".to_string(),
            "normal".to_string(),
            "--depth".to_string(),
            "0".to_string(),
            "-f".to_string(),
            "{f}".to_string(),
        ];
        if has_lock {
            if offline {
                args.push("--offline".to_string());
            }
            args.push("--locked".to_string());
        }
        if !explicit.is_empty() {
            args.push("--features".to_string());
            args.push(explicit.join(","));
        }
        execute_trusted_repo_tool(
            canon_root,
            cfg,
            cargo_bin,
            &args,
            &resolved.pkg_dir,
            base_envs,
            timeout_secs,
            MAX_TOOL_OUTPUT_BYTES,
            "cargo tree features",
        )
    };
    let out = if has_lock {
        match run_tree(true) {
            Ok(o) if o.success => Ok(o),
            _ => run_tree(false),
        }
    } else {
        run_tree(false)
    };
    let Ok(out) = out else {
        let mut fallback = explicit.to_vec();
        fallback.sort();
        fallback.dedup();
        return (fallback, false);
    };
    if !out.success {
        let mut fallback = explicit.to_vec();
        fallback.sort();
        fallback.dedup();
        return (fallback, false);
    }
    let Some(first_line) = out.stdout.lines().next() else {
        return (Vec::new(), true);
    };
    let mut feats: Vec<String> = first_line
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    feats.sort();
    feats.dedup();
    (feats, true)
}

fn normalize_symbol_rel(symbol: &str, crate_ident: &str) -> (String, bool) {
    let rel = symbol
        .strip_prefix(&format!("{crate_ident}::"))
        .or_else(|| symbol.strip_prefix("crate::"))
        .unwrap_or(symbol)
        .to_string();
    let is_qualified = rel.contains("::");
    (rel, is_qualified)
}

/// Extract structured compiler IR facts for `symbol` inside a trusted Rust repo.
/// Raw `.llbc`, `.mir`, and `.ll` stay inside an ephemeral scratch dir under
/// `$TMPDIR` and are deleted on return.
pub fn inspect_rust_ir(
    repo_root: &Path,
    symbol: &str,
    opts: &RustIrOptions,
    cfg: &ProveRsConfig,
) -> Result<RustIrReport> {
    let canon_root = validate_trusted_repo_root(repo_root, cfg)?;
    validate_rust_symbol(symbol)?;
    if let Some(pkg) = &opts.package {
        validate_package_name(pkg)?;
    }
    let timeout_secs = opts.timeout_secs.unwrap_or(cfg.default_ir_timeout_secs).max(1);
    let data_dir = cfg.data_dir.clone().or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/braind/lean4"))
    });

    let scratch = tempfile::Builder::new()
        .prefix("braind-ir-")
        .tempdir()?;
    let target_dir = scratch.path().join("target");
    let target_dir_str = target_dir.display().to_string();
    let scratch_str = scratch.path().display().to_string();
    let base_envs: [(&str, &str); 4] = [
        ("CARGO_TARGET_DIR", &target_dir_str),
        ("CARGO_PROFILE_DEV_DEBUG", "0"),
        ("CARGO_INCREMENTAL", "0"),
        ("TMPDIR", &scratch_str),
    ];

    let cargo_bin = resolve_user_tool("cargo");
    let rustc_bin = resolve_user_tool("rustc");
    let charon_bin = pinned_or_user_tool(data_dir.as_deref(), "charon");
    let aeneas_bin = pinned_or_user_tool(data_dir.as_deref(), "aeneas");

    // Probe tool versions cleanly.
    let rustc_version = execute_trusted_repo_tool(
        &canon_root,
        cfg,
        &rustc_bin,
        &["--version".into()],
        &canon_root,
        &base_envs,
        15,
        MAX_TOOL_OUTPUT_BYTES,
        "rustc --version",
    )
    .ok()
    .and_then(|o| o.stdout.lines().next().map(str::to_string));
    let charon_version = execute_trusted_repo_tool(
        &canon_root,
        cfg,
        &charon_bin,
        &["version".into()],
        &canon_root,
        &base_envs,
        15,
        MAX_TOOL_OUTPUT_BYTES,
        "charon version",
    )
    .ok()
    .and_then(|o| o.stdout.lines().next().map(str::to_string));
    let aeneas_version = execute_trusted_repo_tool(
        &canon_root,
        cfg,
        &aeneas_bin,
        &["-version".into()],
        &canon_root,
        &base_envs,
        15,
        MAX_TOOL_OUTPUT_BYTES,
        "aeneas -version",
    )
    .ok()
    .and_then(|o| o.stdout.lines().next().map(str::to_string));

    // Pass A: contained Cargo metadata + single target identity (crate_ident may differ from pkg_name).
    let resolved = resolve_contained_cargo_package(
        &canon_root,
        cfg,
        opts.package.as_deref(),
        opts.crate_lib_or_bin.as_deref(),
        &base_envs,
        timeout_secs,
    )?;
    let pkg_name = resolved.pkg_name.clone();
    let crate_ident = resolved.crate_ident.clone();
    let manifest_path = resolved.manifest_path.clone();
    let (rel_sym, is_qualified) = normalize_symbol_rel(symbol, &crate_ident);

    // Pass B: charon cargo --preset=aeneas --start-from <symbol> + reachable-body walk + aeneas dry-run.
    // Runs before source/Clippy scoping so we can bind spans directly to Charon's resolved declaration.
    let llbc_path = scratch.path().join("slice.llbc");
    let charon_start = normalize_charon_start_from(symbol, &crate_ident);
    // When targeting `--bin` in a package that also has a `lib`, cargo invokes
    // charon-driver on the `lib` dependency first where bin-only items do not
    // exist; `--start-from-if-exists` lets the `bin` pass emit the real LLBC
    // while `walk_llbc_reachable` still reports `SymbolNotFoundInLlbc` if missing.
    let start_flag = match resolved.target {
        TargetSelection::Bin(_) => "--start-from-if-exists",
        TargetSelection::Lib => "--start-from",
    };
    let mut charon_args = vec![
        "cargo".to_string(),
        "--preset=aeneas".to_string(),
        start_flag.to_string(),
        charon_start.clone(),
        "--dest-file".to_string(),
        llbc_path.display().to_string(),
        "--".to_string(),
        "--manifest-path".to_string(),
        manifest_path.display().to_string(),
        "--package".to_string(),
        pkg_name.clone(),
    ];
    if !opts.features.is_empty() {
        charon_args.push("--features".to_string());
        charon_args.push(opts.features.join(","));
    }
    charon_args.extend(resolved.target.cargo_args());

    let charon_out = execute_trusted_repo_tool(
        &canon_root,
        cfg,
        &charon_bin,
        &charon_args,
        &resolved.pkg_dir,
        &base_envs,
        timeout_secs,
        MAX_TOOL_OUTPUT_BYTES,
        "charon cargo",
    )?;

    let mut coverage_reasons = Vec::new();
    let mut incomplete_reasons = Vec::new();
    let mut raw_llbc_bytes = 0u64;
    let mut pretty_llbc = String::new();
    let mut pretty_llbc_truncated = false;
    let mut reachable_opaques = Vec::new();
    let mut has_unsafe_sig = false;
    let mut has_unsafe_body = false;
    let mut has_dyn_dispatch = false;
    let mut has_interior_mut = false;
    let mut unresolved_dispatch_flag = false;
    let mut llbc_confirmed_target = false;
    let mut llbc_ambiguous = false;
    let mut llbc_decl_span: Option<DeclSpan> = None;
    let mut target_impl_prov: Option<TargetImplProvenance> = None;
    let mut full_pretty_llbc: Option<String> = None;
    let mut resolved_rel_path: Option<String> = if is_qualified {
        Some(rel_sym.clone())
    } else {
        None
    };
    let mut loop_obs = Obs::Incomplete {
        reason: IncompleteReason::LlbcMissing,
    };
    let mut fan_in_obs = Obs::Incomplete {
        reason: IncompleteReason::TargetSliceOnly,
    };
    let mut externally_reachable = true;

    let coverage: CoverageState;

    if charon_out.success && llbc_path.is_file() {
        let llbc_bytes = read_bounded_file(&llbc_path, MAX_ARTIFACT_BYTES)?;
        raw_llbc_bytes = llbc_bytes.len() as u64;
        let llbc_json: Value = serde_json::from_slice(&llbc_bytes)?;

        // Pretty-print bounded slice for downstream System-1 / human inspection.
        if let Ok(pp) = execute_trusted_repo_tool(
            &canon_root,
            cfg,
            &charon_bin,
            &[
                "pretty-print".into(),
                "--include-safety".into(),
                "--hide-storage-statements".into(),
                llbc_path.display().to_string(),
            ],
            scratch.path(),
            &base_envs,
            timeout_secs.min(30),
            MAX_TOOL_OUTPUT_BYTES,
            "charon pretty-print",
        ) {
            if pp.success {
                let (s, trunc) = truncate_utf8(&pp.stdout, MAX_PRETTY_LLBC_BYTES);
                pretty_llbc = s;
                pretty_llbc_truncated = trunc;
                full_pretty_llbc = Some(pp.stdout);
            }
        }

        let walk = walk_llbc_reachable(&llbc_json, &crate_ident, &rel_sym, is_qualified);
        reachable_opaques = walk.reachable_opaques;
        has_unsafe_sig = walk.has_unsafe_sig;
        has_unsafe_body = walk.has_unsafe_body;
        has_dyn_dispatch = walk.has_dyn_dispatch;
        has_interior_mut = walk.has_interior_mut;
        unresolved_dispatch_flag = walk.unresolved_dispatch;
        if let Some(rp) = walk.resolved_rel_path {
            resolved_rel_path = Some(rp);
        }
        llbc_confirmed_target = walk.target_found && resolved_rel_path.is_some();
        llbc_ambiguous = !walk.ambiguous_candidates.is_empty();
        if llbc_confirmed_target {
            if let (Some(rp), Some(full_pp)) =
                (resolved_rel_path.as_deref(), full_pretty_llbc.as_deref())
            {
                target_impl_prov = compute_llbc_target_provenance(
                    &llbc_json,
                    full_pp,
                    &resolved.pkg_dir,
                    &canon_root,
                    &crate_ident,
                    rp,
                );
            }
        }
        if let Some((file_id, beg_line, end_line)) = walk.root_span {
            llbc_decl_span = resolve_llbc_decl_span(
                &llbc_json,
                file_id,
                beg_line,
                end_line,
                &canon_root,
                &resolved.workspace_root,
                &resolved.pkg_dir,
            );
        }
        loop_obs = walk.loop_obs;
        fan_in_obs = walk.fan_in_obs;
        externally_reachable = walk.externally_reachable;

        if !walk.ambiguous_candidates.is_empty() {
            coverage = CoverageState::Unknown;
            coverage_reasons.push(format!(
                "ambiguous symbol {symbol:?} matched multiple local declarations: {:?}",
                walk.ambiguous_candidates
            ));
            incomplete_reasons.push(IncompleteReason::AmbiguousSymbol {
                candidates: walk.ambiguous_candidates,
            });
        } else if !walk.target_found {
            coverage = CoverageState::Unknown;
            coverage_reasons.push(format!("target symbol {symbol:?} not located in LLBC"));
            incomplete_reasons.push(IncompleteReason::SymbolNotFoundInLlbc);
        } else {
            if walk.unresolved_dispatch {
                incomplete_reasons.push(IncompleteReason::UnresolvedDynamicCall);
            }
            let mut blockers = Vec::new();
            if has_unsafe_sig {
                blockers.push("function signature is unsafe".to_string());
            }
            if has_unsafe_body {
                blockers.push("reachable body contains unsafe call or operation".to_string());
            }
            if has_dyn_dispatch {
                blockers.push("reachable body uses dynamic trait-object or indirect call".to_string());
            }
            if has_interior_mut {
                blockers.push("reachable body references interior mutability type".to_string());
            }
            for op in &reachable_opaques {
                match op.kind {
                    OpaqueKind::UnsafeStdPrimitive => {
                        blockers.push(format!("reachable unsafe primitive <opaque>: {}", op.symbol));
                    }
                    OpaqueKind::UnresolvedExternal => {
                        blockers.push(format!("reachable unresolved external <opaque>: {}", op.symbol));
                    }
                    OpaqueKind::ModeledPrimitive | OpaqueKind::ExplicitAssumption => {}
                }
            }

            if !blockers.is_empty() {
                coverage = CoverageState::Blocked;
                coverage_reasons.extend(blockers);
            } else if walk.unresolved_dispatch {
                coverage = CoverageState::Unknown;
                coverage_reasons.push("unresolved indirect or trait-method call edge".to_string());
            } else {
                // Run both `aeneas -borrow-check` AND `aeneas -backend lean` dry-run;
                // CoverageState::SupportedConfirmed requires the lean backend to succeed!
                let bc = execute_trusted_repo_tool(
                    &canon_root,
                    cfg,
                    &aeneas_bin,
                    &["-borrow-check".into(), llbc_path.display().to_string()],
                    scratch.path(),
                    &base_envs,
                    timeout_secs,
                    MAX_TOOL_OUTPUT_BYTES,
                    "aeneas -borrow-check",
                )?;
                let lean_out_dir = scratch.path().join("lean_out");
                fs::create_dir_all(&lean_out_dir)?;
                let lean_dry = if bc.success {
                    Some(execute_trusted_repo_tool(
                        &canon_root,
                        cfg,
                        &aeneas_bin,
                        &[
                            "-backend".into(),
                            "lean".into(),
                            "-dest".into(),
                            lean_out_dir.display().to_string(),
                            llbc_path.display().to_string(),
                        ],
                        scratch.path(),
                        &base_envs,
                        timeout_secs,
                        MAX_TOOL_OUTPUT_BYTES,
                        "aeneas -backend lean dry-run",
                    )?)
                } else {
                    None
                };

                match (bc.success, lean_dry) {
                    (true, Some(dry)) if dry.success => {
                        coverage = CoverageState::SupportedConfirmed;
                    }
                    (false, _) => {
                        coverage = CoverageState::Blocked;
                        let snippet = first_non_empty_line(&bc.stderr, &bc.stdout);
                        coverage_reasons.push(format!("aeneas -borrow-check rejected slice: {snippet}"));
                    }
                    (true, Some(dry)) => {
                        coverage = CoverageState::Blocked;
                        let snippet = first_non_empty_line(&dry.stderr, &dry.stdout);
                        coverage_reasons.push(format!("aeneas -backend lean dry-run failed: {snippet}"));
                        incomplete_reasons.push(IncompleteReason::AeneasDryRunFailed {
                            detail: snippet,
                        });
                    }
                    _ => {
                        coverage = CoverageState::Unknown;
                    }
                }
            }
        }
    } else {
        coverage = CoverageState::Unknown;
        let snippet = first_non_empty_line(&charon_out.stderr, &charon_out.stdout);
        coverage_reasons.push(format!("charon failed to extract {charon_start:?}: {snippet}"));
        incomplete_reasons.push(IncompleteReason::LlbcMissing);
    }

    // Pass C: `-O0` MIR + `-O2` LLVM-IR check provenance (separate known vs surviving!).
    let target_match_rel = resolved_rel_path.as_deref().unwrap_or(&rel_sym);
    let target_exact = resolved_rel_path.is_some() || is_qualified;

    let decl_span = llbc_decl_span.or_else(|| {
        if llbc_ambiguous {
            return None;
        }
        find_qualified_rust_decl_span(
            &canon_root,
            &resolved.src_path,
            opts.source_file_hint.as_deref(),
            target_match_rel,
            target_exact,
        )
    });

    // Target-scoped source excerpt, doc sections, I/O scan, and Clippy hazards.
    let src_scan = scan_target_source(decl_span.as_ref());
    let clippy_hazards = if opts.run_clippy {
        run_clippy_hazards(
            &canon_root,
            &resolved.workspace_root,
            &resolved.pkg_dir,
            cfg,
            &cargo_bin,
            &manifest_path,
            &pkg_name,
            &resolved.target,
            &opts.features,
            decl_span.as_ref(),
            &base_envs,
            timeout_secs,
        )
    } else {
        Vec::new()
    };

    let mut checks = if opts.run_pass_c {
        let (ev, mir_fan_in) = run_pass_c_checks(
            &canon_root,
            cfg,
            &cargo_bin,
            &resolved,
            &opts.features,
            target_match_rel,
            target_exact,
            llbc_confirmed_target,
            has_dyn_dispatch || unresolved_dispatch_flag,
            &target_dir,
            &base_envs,
            timeout_secs,
            incomplete_reasons,
        );
        if let Some(callers) = mir_fan_in {
            let hidden_callers =
                !llbc_confirmed_target || externally_reachable || callers.taken_as_value;
            fan_in_obs = if hidden_callers {
                Obs::Incomplete {
                    reason: IncompleteReason::UncountedCallersPossible {
                        lower_bound: callers.direct,
                    },
                }
            } else {
                Obs::Complete(callers.direct)
            };
        }
        ev
    } else {
        incomplete_reasons.push(IncompleteReason::PassCSkipped);
        CheckEvidence {
            known_mir_and_attributed: CheckKindCounts::default(),
            surviving_opt_checks: CheckKindCounts::default(),
            unattributed_caller_panics: 0,
            mir_complete: false,
            opt_elision_complete: false,
            llvm_symbol_state: LlvmSymbolState::Skipped,
            incomplete_reasons,
        }
    };

    let kani_harnesses = if opts.run_kani_list {
        match discover_kani_harnesses_checked(
            &canon_root,
            cfg,
            &resolved.pkg_dir,
            &base_envs,
            timeout_secs.min(60),
        ) {
            Ok(list) => list,
            Err(e) => {
                checks.incomplete_reasons.push(IncompleteReason::KaniListFailed {
                    detail: e.to_string(),
                });
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };

    let resolved_symbol = if llbc_confirmed_target {
        resolved_rel_path
            .as_deref()
            .map(|rp| format!("{crate_ident}::{rp}"))
    } else {
        None
    };

    let (effective_features, effective_features_known) = query_cargo_effective_features(
        &canon_root,
        cfg,
        &cargo_bin,
        &resolved,
        &opts.features,
        &base_envs,
        timeout_secs.min(30),
    );
    let target_source_file = target_impl_prov
        .as_ref()
        .map(|p| p.decl_source_file.clone())
        .or(src_scan.target_source_file);
    let target_impl_digest = target_impl_prov.map(|p| p.impl_digest);

    Ok(RustIrReport {
        schema: "brain-verify/rust-ir@1".to_string(),
        repo_root: canon_root.display().to_string(),
        package: pkg_name,
        symbol: symbol.to_string(),
        compile_config: CompileConfig {
            profile: "dev-probe".to_string(),
            target_triple: None,
            features: opts.features.clone(),
            effective_features,
            effective_features_known,
            overflow_checks: true,
            opt_level_mir: "0".to_string(),
            opt_level_llvm: "2".to_string(),
            codegen_units: 1,
            rustc_version,
            charon_version,
            aeneas_version,
            aeneas_pin: DEFAULT_AENEAS_PIN.to_string(),
            monomorphized_instance: None,
        },
        coverage,
        coverage_reasons,
        reachable_opaques,
        has_unsafe_sig,
        has_unsafe_body,
        has_dyn_dispatch,
        has_interior_mut,
        loop_obs,
        fan_in_obs,
        checks,
        has_safety_doc: src_scan.has_safety_doc,
        safety_doc_excerpt: src_scan.safety_doc_excerpt,
        has_panics_doc: src_scan.has_panics_doc,
        panics_doc_excerpt: src_scan.panics_doc_excerpt,
        has_io_or_async: src_scan.has_io_or_async,
        clippy_hazards,
        pretty_llbc,
        pretty_llbc_truncated,
        raw_llbc_bytes,
        kani_harnesses,
        target_source_excerpt: src_scan.target_source_excerpt,
        crate_name: Some(crate_ident),
        resolved_symbol,
        target_source_file,
        target_source_sha256: src_scan.target_source_sha256,
        target_impl_digest,
    })
}

fn pinned_or_user_tool(data_dir: Option<&Path>, name: &str) -> PathBuf {
    if let Some(dir) = data_dir {
        let cand = dir.join(DEFAULT_AENEAS_PIN).join(name);
        if cand.is_file() {
            return cand;
        }
    }
    resolve_user_tool(name)
}

fn normalize_charon_start_from(symbol: &str, crate_ident: &str) -> String {
    if symbol.starts_with(&format!("{crate_ident}::")) || symbol.starts_with("crate::") {
        symbol.to_string()
    } else {
        format!("{crate_ident}::{symbol}")
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

fn first_non_empty_line(stderr: &str, stdout: &str) -> String {
    stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown failure")
        .chars()
        .take(240)
        .collect()
}

/// Resolve a single contained Cargo package and exact lib/bin target inside
/// `canon_root` and `cfg.trusted_repo_roots`, refusing ancestor workspace
/// escapes, sibling packages outside `canon_root`, and ambiguous multi-target
/// selections.
pub fn resolve_contained_cargo_package(
    canon_root: &Path,
    cfg: &ProveRsConfig,
    package: Option<&str>,
    crate_lib_or_bin: Option<&str>,
    base_envs: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<ResolvedCargoTarget> {
    if let Some(pkg) = package {
        validate_package_name(pkg)?;
    }
    let root_manifest = canon_root.join("Cargo.toml");
    if !root_manifest.is_file() {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "repo_root {} has no Cargo.toml; refusing Cargo ancestor workspace discovery",
            canon_root.display()
        )));
    }
    let canon_root_manifest = fs::canonicalize(&root_manifest).map_err(|e| {
        VerifyError::PathViolation(format!(
            "cannot canonicalize {}: {e}",
            root_manifest.display()
        ))
    })?;
    if !canon_root_manifest.starts_with(canon_root) {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "manifest {} resolves outside repo_root {}",
            canon_root_manifest.display(),
            canon_root.display()
        )));
    }

    let cargo_bin = resolve_user_tool("cargo");
    let mut args = vec![
        "metadata".to_string(),
        "--manifest-path".to_string(),
        canon_root_manifest.display().to_string(),
        "--format-version".to_string(),
        "1".to_string(),
        "--no-deps".to_string(),
    ];
    if canon_root.join("Cargo.lock").is_file() {
        args.push("--locked".to_string());
    }
    let out = execute_trusted_repo_tool(
        canon_root,
        cfg,
        &cargo_bin,
        &args,
        canon_root,
        base_envs,
        timeout_secs.min(60),
        MAX_TOOL_OUTPUT_BYTES,
        "cargo metadata",
    )?;
    if !out.success {
        return Err(VerifyError::CommandFailed {
            step: "cargo metadata".into(),
            detail: first_non_empty_line(&out.stderr, &out.stdout),
        });
    }
    let meta: Value = serde_json::from_str(&out.stdout)?;
    let ws_root_raw = meta["workspace_root"].as_str().ok_or_else(|| {
        VerifyError::CommandFailed {
            step: "cargo metadata".into(),
            detail: "missing workspace_root".into(),
        }
    })?;
    let canon_ws_root = validate_trusted_repo_root(Path::new(ws_root_raw), cfg)?;
    if !canon_ws_root.starts_with(canon_root) && !canon_root.starts_with(&canon_ws_root) {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "workspace_root {} is disconnected from repo_root {}",
            canon_ws_root.display(),
            canon_root.display()
        )));
    }
    // Reject escaping to an ancestor workspace root above the requested repo_root.
    if canon_ws_root != canon_root && canon_root.starts_with(&canon_ws_root) {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "Cargo manifest {} belongs to ancestor workspace {} outside repo_root {}; trust and pass the workspace root explicitly",
            canon_root_manifest.display(),
            canon_ws_root.display(),
            canon_root.display()
        )));
    }

    let pkgs = meta["packages"].as_array().ok_or_else(|| {
        VerifyError::CommandFailed {
            step: "cargo metadata".into(),
            detail: "missing packages array".into(),
        }
    })?;
    let selected = if let Some(wanted) = package {
        pkgs.iter()
            .find(|p| p["name"].as_str() == Some(wanted))
            .ok_or_else(|| VerifyError::InvalidManifest(format!("package {wanted:?} not found")))?
    } else if let Some(exact) = pkgs.iter().find(|p| {
        p["manifest_path"]
            .as_str()
            .and_then(|mp| fs::canonicalize(mp).ok())
            .is_some_and(|cp| cp == canon_root_manifest)
    }) {
        exact
    } else if pkgs.len() == 1 {
        &pkgs[0]
    } else {
        return Err(VerifyError::InvalidManifest(
            "virtual workspace contains multiple packages; specify `package`".into(),
        ));
    };

    let pkg_name = selected["name"].as_str().unwrap_or("crate").to_string();
    let sel_manifest_raw = selected["manifest_path"].as_str().ok_or_else(|| {
        VerifyError::CommandFailed {
            step: "cargo metadata".into(),
            detail: "selected package missing manifest_path".into(),
        }
    })?;
    let canon_manifest = fs::canonicalize(sel_manifest_raw).map_err(|e| {
        VerifyError::PathViolation(format!(
            "cannot canonicalize selected manifest {sel_manifest_raw:?}: {e}"
        ))
    })?;
    if !canon_manifest.starts_with(canon_root) {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "selected package {pkg_name:?} manifest {} resolves outside repo_root {}",
            canon_manifest.display(),
            canon_root.display()
        )));
    }
    let canon_pkg_dir = canon_manifest
        .parent()
        .ok_or_else(|| VerifyError::PathViolation("manifest has no parent directory".into()))?
        .to_path_buf();
    let _ = validate_trusted_repo_root(&canon_pkg_dir, cfg)?;

    let mut lib_target: Option<(String, PathBuf)> = None;
    let mut bins: Vec<(String, PathBuf)> = Vec::new();
    if let Some(targets) = selected["targets"].as_array() {
        for t in targets {
            let kinds = t["kind"].as_array();
            let is_lib = kinds.is_some_and(|ks| {
                ks.iter().any(|k| {
                    matches!(
                        k.as_str(),
                        Some("lib" | "rlib" | "cdylib" | "dylib" | "staticlib")
                    )
                })
            });
            let is_bin = kinds.is_some_and(|ks| ks.iter().any(|k| k.as_str() == Some("bin")));
            let Some(src_raw) = t["src_path"].as_str() else {
                continue;
            };
            if is_lib && lib_target.is_none() {
                let lname = t["name"].as_str().unwrap_or(&pkg_name).to_string();
                lib_target = Some((lname, PathBuf::from(src_raw)));
            }
            if is_bin {
                if let Some(bname) = t["name"].as_str() {
                    bins.push((bname.to_string(), PathBuf::from(src_raw)));
                }
            }
        }
    }

    let (target, target_name, raw_src_path) = match crate_lib_or_bin {
        Some("lib") => {
            let (lname, src) = lib_target.ok_or_else(|| {
                VerifyError::InvalidManifest(format!("package {pkg_name:?} has no lib target"))
            })?;
            (TargetSelection::Lib, lname, src)
        }
        Some(wanted_bin) => {
            validate_package_name(wanted_bin)?;
            let (bname, src) = bins
                .into_iter()
                .find(|(n, _)| n == wanted_bin)
                .ok_or_else(|| {
                    VerifyError::InvalidManifest(format!(
                        "package {pkg_name:?} has no bin target {wanted_bin:?}"
                    ))
                })?;
            (TargetSelection::Bin(bname.clone()), bname, src)
        }
        None => {
            if let Some((lname, src)) = lib_target {
                (TargetSelection::Lib, lname, src)
            } else if bins.len() == 1 {
                let (bname, src) = bins.remove(0);
                (TargetSelection::Bin(bname.clone()), bname, src)
            } else if bins.is_empty() {
                return Err(VerifyError::InvalidManifest(format!(
                    "package {pkg_name:?} has neither a lib nor a bin target"
                )));
            } else {
                return Err(VerifyError::InvalidManifest(format!(
                    "package {pkg_name:?} has multiple bin targets and no lib; specify `crate_lib_or_bin`"
                )));
            }
        }
    };
    let crate_ident = target_name.replace('-', "_");

    let canon_src_path = fs::canonicalize(&raw_src_path).map_err(|e| {
        VerifyError::PathViolation(format!(
            "cannot canonicalize target src_path {}: {e}",
            raw_src_path.display()
        ))
    })?;
    if !canon_src_path.starts_with(&canon_pkg_dir) || !canon_src_path.starts_with(canon_root) {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "selected target src_path {} escapes package dir {} or repo_root {}",
            canon_src_path.display(),
            canon_pkg_dir.display(),
            canon_root.display()
        )));
    }

    Ok(ResolvedCargoTarget {
        pkg_name,
        crate_ident,
        manifest_path: canon_manifest,
        pkg_dir: canon_pkg_dir,
        workspace_root: canon_ws_root,
        target,
        src_path: canon_src_path,
    })
}

#[derive(Debug, Clone)]
struct DeclSpan {
    canon_file: PathBuf,
    rel_file: String,
    doc_start_line: u32,
    start_line: u32,
    end_line: u32,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

/// Blank Rust comments, string literals, raw strings, and char literals while
/// preserving newlines and keeping lifetimes (`'a`, `'_`, `'static`) intact.
fn strip_rust_lexical(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        // Nested block comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.push(b' ');
            out.push(b' ');
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                } else if bytes[i] == b'\n' {
                    out.push(b'\n');
                    i += 1;
                } else {
                    out.push(b' ');
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
        let raw_prefix = if b == b'r' {
            Some(1)
        } else if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
            Some(2)
        } else {
            None
        };
        if let Some(plen) = raw_prefix {
            let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_is_ident {
                let mut j = i + plen;
                let mut hashes = 0usize;
                while j < bytes.len() && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    out.extend(std::iter::repeat_n(b' ', j + 1 - i));
                    i = j + 1;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && i + 1 + hashes <= bytes.len()
                            && bytes[i + 1..i + 1 + hashes].iter().all(|c| *c == b'#')
                        {
                            out.extend(std::iter::repeat_n(b' ', hashes + 1));
                            i += 1 + hashes;
                            break;
                        }
                        if bytes[i] == b'\n' {
                            out.push(b'\n');
                        } else {
                            out.push(b' ');
                        }
                        i += 1;
                    }
                    continue;
                }
            }
        }
        // Normal / byte / C string literal
        let str_prefix = if b == b'"' {
            Some(1)
        } else if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_is_ident { Some(2) } else { None }
        } else {
            None
        };
        if let Some(plen) = str_prefix {
            out.extend(std::iter::repeat_n(b' ', plen));
            i += plen;
            while i < bytes.len() {
                let ch = bytes[i];
                if ch == b'\\' && i + 1 < bytes.len() {
                    out.push(b' ');
                    out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    i += 2;
                    continue;
                }
                if ch == b'"' {
                    out.push(b' ');
                    i += 1;
                    break;
                }
                out.push(if ch == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            continue;
        }
        // Char literal (distinguished from lifetime `'a` by closing `'`).
        if b == b'\'' {
            if let Some(end_idx) = match_char_literal_end(bytes, i) {
                for &ch in &bytes[i..=end_idx] {
                    out.push(if ch == b'\n' { b'\n' } else { b' ' });
                }
                i = end_idx + 1;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn match_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    if start + 2 >= bytes.len() || bytes[start] != b'\'' {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        if j >= bytes.len() {
            return None;
        }
        if bytes[j] == b'u' && j + 1 < bytes.len() && bytes[j + 1] == b'{' {
            j += 2;
            while j < bytes.len() && bytes[j] != b'}' && j - start <= 12 {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b'}' && bytes[j + 1] == b'\'' {
                return Some(j + 1);
            }
            return None;
        }
        if bytes[j] == b'x' && j + 3 < bytes.len() && bytes[j + 3] == b'\'' {
            return Some(j + 3);
        }
        if j + 1 < bytes.len() && bytes[j + 1] == b'\'' {
            return Some(j + 1);
        }
        return None;
    }
    // Single UTF-8 scalar followed immediately by `'`.
    let rest = std::str::from_utf8(&bytes[start + 1..]).ok()?;
    let mut chars = rest.chars();
    let ch = chars.next()?;
    if ch == '\'' || ch == '\n' {
        return None;
    }
    let next_idx = start + 1 + ch.len_utf8();
    if next_idx < bytes.len() && bytes[next_idx] == b'\'' {
        Some(next_idx)
    } else {
        None
    }
}

fn strip_mir_strings_and_comments(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        let raw_prefix = if b == b'r' {
            Some(1)
        } else if (b == b'b' || b == b'c') && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
            Some(2)
        } else {
            None
        };
        if let Some(plen) = raw_prefix {
            let prev_is_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_is_ident {
                let mut j = i + plen;
                let mut hashes = 0usize;
                while j < bytes.len() && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    out.extend(std::iter::repeat_n(b' ', j + 1 - i));
                    i = j + 1;
                    while i < bytes.len() {
                        if bytes[i] == b'"'
                            && i + 1 + hashes <= bytes.len()
                            && bytes[i + 1..i + 1 + hashes].iter().all(|c| *c == b'#')
                        {
                            out.extend(std::iter::repeat_n(b' ', hashes + 1));
                            i += 1 + hashes;
                            break;
                        }
                        out.push(b' ');
                        i += 1;
                    }
                    continue;
                }
            }
        }
        if b == b'"' {
            out.push(b' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    out.push(b' ');
                    i += 1;
                    break;
                }
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        if b == b'\'' {
            if let Some(end_idx) = match_char_literal_end(bytes, i) {
                out.extend(std::iter::repeat_n(b' ', end_idx + 1 - i));
                i = end_idx + 1;
                continue;
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn expand_decl_span(canon_file: PathBuf, canon_root: &Path, beg_line: u32, end_line: u32) -> Option<DeclSpan> {
    let rel_file = canon_file
        .strip_prefix(canon_root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    let bytes = read_bounded_file(&canon_file, 2 * 1024 * 1024).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let start_idx = (beg_line.saturating_sub(1) as usize).min(lines.len().saturating_sub(1));
    let mut doc_idx = start_idx;
    while doc_idx > 0 {
        let prev = lines[doc_idx - 1].trim_start();
        if prev.starts_with("///") || prev.starts_with("#[") {
            doc_idx -= 1;
        } else {
            break;
        }
    }
    let stripped = strip_rust_lexical(text);
    let slines: Vec<&str> = stripped.lines().collect();
    let mut item_end_idx = (end_line.saturating_sub(1) as usize)
        .max(start_idx)
        .min(lines.len().saturating_sub(1));
    // Walk lexically from start_idx to ensure end_line encloses the full function body.
    let mut depth = 0i32;
    let mut saw_brace = false;
    for (idx, sl) in slines.iter().enumerate().skip(start_idx) {
        for ch in sl.chars() {
            if ch == '{' {
                depth += 1;
                saw_brace = true;
            } else if ch == '}' {
                depth -= 1;
            }
        }
        if saw_brace && depth <= 0 {
            item_end_idx = item_end_idx.max(idx);
            break;
        }
        if !saw_brace && sl.contains(';') {
            item_end_idx = item_end_idx.max(idx);
            break;
        }
    }
    Some(DeclSpan {
        canon_file,
        rel_file,
        doc_start_line: (doc_idx + 1) as u32,
        start_line: (start_idx + 1) as u32,
        end_line: (item_end_idx + 1) as u32,
    })
}

fn resolve_llbc_decl_span(
    llbc_json: &Value,
    file_id: u64,
    beg_line: u32,
    end_line: u32,
    canon_root: &Path,
    workspace_root: &Path,
    pkg_dir: &Path,
) -> Option<DeclSpan> {
    let files = llbc_json.pointer("/translated/files")?.as_array()?;
    let entry = files.iter().find(|f| f["id"].as_u64() == Some(file_id))?;
    let local_raw = entry.pointer("/name/Local")?.as_str()?;
    let p = Path::new(local_raw);
    let cands: Vec<PathBuf> = if p.is_absolute() {
        vec![p.to_path_buf()]
    } else {
        vec![pkg_dir.join(p), workspace_root.join(p), canon_root.join(p)]
    };
    for cand in cands {
        let Ok(canon) = fs::canonicalize(&cand) else {
            continue;
        };
        if canon.starts_with(canon_root) && canon.is_file() {
            return expand_decl_span(canon, canon_root, beg_line, end_line);
        }
    }
    None
}

fn is_rs_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn parse_keyword_ident(line: &str, kw: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while let Some(rel) = line[i..].find(kw) {
        let pos = i + rel;
        let left_ok = pos == 0 || !is_rs_ident_byte(bytes[pos - 1]);
        let after = pos + kw.len();
        let right_ok = after < bytes.len() && bytes[after].is_ascii_whitespace();
        if left_ok && right_ok {
            let rest = line[after..].trim_start();
            let id_end = rest
                .bytes()
                .position(|c| !is_rs_ident_byte(c))
                .unwrap_or(rest.len());
            if id_end > 0 {
                return Some(rest[..id_end].to_string());
            }
        }
        i = pos + 1;
    }
    None
}

fn collect_rust_fn_decls(
    canon_root: &Path,
    file: &Path,
    mod_prefix: &[String],
    out: &mut Vec<(String, PathBuf, u32)>,
    visited: &mut BTreeSet<PathBuf>,
) {
    let Ok(canon) = fs::canonicalize(file) else {
        return;
    };
    if !canon.starts_with(canon_root) || !canon.is_file() || !visited.insert(canon.clone()) {
        return;
    }
    let Ok(bytes) = read_bounded_file(&canon, 2 * 1024 * 1024) else {
        return;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return;
    };
    let stripped = strip_rust_lexical(text);
    let mut mod_stack: Vec<(String, i32)> = Vec::new();
    let mut pending_mod: Option<String> = None;
    let mut depth = 0i32;

    let file_name = canon.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let is_root_or_mod_rs =
        matches!(file_name, "lib.rs" | "main.rs" | "mod.rs");
    let sub_dir = if is_root_or_mod_rs {
        canon.parent().map(Path::to_path_buf)
    } else {
        canon
            .file_stem()
            .and_then(|s| canon.parent().map(|p| p.join(s)))
    };

    for (idx, sl) in stripped.lines().enumerate() {
        let trimmed = sl.trim();
        let line_no = (idx + 1) as u32;
        if let Some(mname) = parse_keyword_ident(trimmed, "mod") {
            let after_mod = trimmed.split(&mname).nth(1).unwrap_or("").trim_start();
            if after_mod.starts_with(';') {
                // External file module `mod foo;`.
                if let Some(ref sd) = sub_dir {
                    let mut next_prefix = mod_prefix.to_vec();
                    for (m, _) in &mod_stack {
                        next_prefix.push(m.clone());
                    }
                    next_prefix.push(mname.clone());
                    let c1 = sd.join(format!("{mname}.rs"));
                    let c2 = sd.join(&mname).join("mod.rs");
                    if c1.is_file() {
                        collect_rust_fn_decls(canon_root, &c1, &next_prefix, out, visited);
                    } else if c2.is_file() {
                        collect_rust_fn_decls(canon_root, &c2, &next_prefix, out, visited);
                    }
                }
            } else {
                pending_mod = Some(mname);
            }
        }
        if let Some(fname) = parse_keyword_ident(trimmed, "fn") {
            let mut full: Vec<String> = mod_prefix.to_vec();
            for (m, _) in &mod_stack {
                full.push(m.clone());
            }
            full.push(fname);
            out.push((full.join("::"), canon.clone(), line_no));
        }
        for ch in sl.chars() {
            if ch == '{' {
                if let Some(pm) = pending_mod.take() {
                    mod_stack.push((pm, depth));
                }
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                while mod_stack.last().is_some_and(|(_, d)| depth <= *d) {
                    mod_stack.pop();
                }
            }
        }
    }
}

fn find_qualified_rust_decl_span(
    canon_root: &Path,
    default_src: &Path,
    hint: Option<&Path>,
    target_rel_path: &str,
    exact_qualified: bool,
) -> Option<DeclSpan> {
    let mut decls = Vec::new();
    let mut visited = BTreeSet::new();
    if let Some(h) = hint {
        let p = if h.is_absolute() {
            h.to_path_buf()
        } else {
            canon_root.join(h)
        };
        collect_rust_fn_decls(canon_root, &p, &[], &mut decls, &mut visited);
    }
    collect_rust_fn_decls(canon_root, default_src, &[], &mut decls, &mut visited);
    let suffix = format!("::{target_rel_path}");
    let matches: Vec<&(String, PathBuf, u32)> = decls
        .iter()
        .filter(|(qname, _, _)| {
            if exact_qualified {
                qname == target_rel_path
            } else {
                qname == target_rel_path || qname.ends_with(&suffix)
            }
        })
        .collect();
    if matches.len() != 1 {
        return None;
    }
    let (_, file, line) = matches[0];
    expand_decl_span(file.clone(), canon_root, *line, *line)
}

#[allow(clippy::too_many_arguments)]
fn run_clippy_hazards(
    canon_root: &Path,
    workspace_root: &Path,
    pkg_dir: &Path,
    cfg: &ProveRsConfig,
    cargo_bin: &Path,
    manifest_path: &Path,
    pkg_name: &str,
    target: &TargetSelection,
    features: &[String],
    decl_span: Option<&DeclSpan>,
    base_envs: &[(&str, &str)],
    timeout_secs: u64,
) -> Vec<ClippyHazard> {
    let Some(ds) = decl_span else {
        return Vec::new();
    };
    let mut args = vec![
        "clippy".to_string(),
        "--message-format=json".to_string(),
        "--manifest-path".to_string(),
        manifest_path.display().to_string(),
        "--package".to_string(),
        pkg_name.to_string(),
    ];
    args.extend(target.cargo_args());
    if !features.is_empty() {
        args.push("--features".to_string());
        args.push(features.join(","));
    }
    args.push("--".to_string());
    for lint in HAZARD_LINTS {
        args.push("-W".to_string());
        args.push((*lint).to_string());
    }
    let Ok(out) = execute_trusted_repo_tool(
        canon_root,
        cfg,
        cargo_bin,
        &args,
        canon_root,
        base_envs,
        timeout_secs.min(60),
        MAX_TOOL_OUTPUT_BYTES,
        "cargo clippy",
    ) else {
        return Vec::new();
    };
    let mut hazards = Vec::new();
    for line in out.stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["reason"].as_str() != Some("compiler-message") {
            continue;
        }
        let msg = &v["message"];
        let Some(code) = msg["code"]["code"].as_str() else {
            continue;
        };
        if !HAZARD_LINTS.contains(&code) {
            continue;
        }
        let text = msg["message"].as_str().unwrap_or("").to_string();
        let Some(span) = msg["spans"].as_array().and_then(|s| s.first()) else {
            continue;
        };
        let Some(span_file_raw) = span["file_name"].as_str() else {
            continue;
        };
        let (Some(line_start), Some(line_end)) = (
            span["line_start"].as_u64().map(|n| n as u32),
            span["line_end"].as_u64().map(|n| n as u32),
        ) else {
            continue;
        };
        let sp = Path::new(span_file_raw);
        let cands = if sp.is_absolute() {
            vec![sp.to_path_buf()]
        } else {
            vec![canon_root.join(sp), workspace_root.join(sp), pkg_dir.join(sp)]
        };
        let file_matches = cands
            .into_iter()
            .any(|c| fs::canonicalize(c).ok().as_ref() == Some(&ds.canon_file));
        let overlaps = line_start <= ds.end_line && line_end >= ds.doc_start_line;
        if file_matches && overlaps && hazards.len() < 32 {
            hazards.push(ClippyHazard {
                lint: code.to_string(),
                message: text,
                span_file: Some(ds.rel_file.clone()),
                line: Some(line_start),
            });
        }
    }
    hazards
}

struct SourceScan {
    has_safety_doc: bool,
    safety_doc_excerpt: Option<String>,
    has_panics_doc: bool,
    panics_doc_excerpt: Option<String>,
    has_io_or_async: bool,
    target_source_excerpt: Option<String>,
    target_source_file: Option<String>,
    target_source_sha256: Option<String>,
}

fn scan_target_source(decl_span: Option<&DeclSpan>) -> SourceScan {
    let Some(ds) = decl_span else {
        return SourceScan {
            has_safety_doc: false,
            safety_doc_excerpt: None,
            has_panics_doc: false,
            panics_doc_excerpt: None,
            has_io_or_async: false,
            target_source_excerpt: None,
            target_source_file: None,
            target_source_sha256: None,
        };
    };
    let Ok(bytes) = read_bounded_file(&ds.canon_file, 2 * 1024 * 1024) else {
        return SourceScan {
            has_safety_doc: false,
            safety_doc_excerpt: None,
            has_panics_doc: false,
            panics_doc_excerpt: None,
            has_io_or_async: false,
            target_source_excerpt: None,
            target_source_file: Some(ds.rel_file.clone()),
            target_source_sha256: None,
        };
    };
    let file_sha = sha256_hex(&bytes);
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return SourceScan {
            has_safety_doc: false,
            safety_doc_excerpt: None,
            has_panics_doc: false,
            panics_doc_excerpt: None,
            has_io_or_async: false,
            target_source_excerpt: None,
            target_source_file: Some(ds.rel_file.clone()),
            target_source_sha256: Some(file_sha),
        };
    };
    let lines: Vec<&str> = text.lines().collect();
    let doc_start = (ds.doc_start_line.saturating_sub(1) as usize).min(lines.len());
    let fn_start = (ds.start_line.saturating_sub(1) as usize).min(lines.len());
    let end = (ds.end_line as usize).min(lines.len()).max(fn_start);
    let mut doc_lines = Vec::new();
    for line in &lines[doc_start..fn_start] {
        let t = line.trim_start();
        if let Some(doc) = t.strip_prefix("///") {
            doc_lines.push(doc.trim());
        }
    }
    let safety_excerpt = extract_doc_section(&doc_lines, "# Safety");
    let panics_excerpt = extract_doc_section(&doc_lines, "# Panics");
    let fn_body = lines[fn_start..end].join("\n");
    let has_io_or_async = fn_body.contains("async fn")
        || fn_body.contains(".await")
        || fn_body.contains("std::fs")
        || fn_body.contains("std::net")
        || fn_body.contains("tokio::")
        || fn_body.contains("reqwest::");
    let (excerpt, _) = truncate_utf8(&lines[doc_start..end].join("\n"), 4096);
    SourceScan {
        has_safety_doc: safety_excerpt.is_some(),
        safety_doc_excerpt: safety_excerpt,
        has_panics_doc: panics_excerpt.is_some(),
        panics_doc_excerpt: panics_excerpt,
        has_io_or_async,
        target_source_excerpt: Some(excerpt),
        target_source_file: Some(ds.rel_file.clone()),
        target_source_sha256: Some(file_sha),
    }
}

fn extract_doc_section(doc_lines: &[&str], heading: &str) -> Option<String> {
    let start = doc_lines.iter().position(|l| l.starts_with(heading))?;
    let mut section = Vec::new();
    for line in &doc_lines[start + 1..] {
        if line.starts_with('#') {
            break;
        }
        if !line.is_empty() {
            section.push(*line);
        }
    }
    Some(section.join(" "))
}

struct LlbcWalkResult {
    target_found: bool,
    ambiguous_candidates: Vec<String>,
    resolved_rel_path: Option<String>,
    root_span: Option<(u64, u32, u32)>,
    reachable_opaques: Vec<ReachableOpaque>,
    has_unsafe_sig: bool,
    has_unsafe_body: bool,
    has_dyn_dispatch: bool,
    has_interior_mut: bool,
    unresolved_dispatch: bool,
    loop_obs: Obs<LoopFacts>,
    fan_in_obs: Obs<u32>,
    /// Whether code outside the crate may call the target.
    externally_reachable: bool,
}

/// `false` only for a free function or inherent method that is neither `pub`
/// nor exported by symbol. Trait methods follow the visibility of their trait
/// and type, so they are treated as reachable.
fn is_externally_reachable(fun_decl: &Value) -> bool {
    let attr_info = &fun_decl["item_meta"]["attr_info"];
    let private = attr_info["public"].as_bool() == Some(false)
        && matches!(
            fun_decl["src"]
                .as_str()
                .or_else(|| fun_decl["src"].as_object()?.keys().next().map(String::as_str)),
            Some("Normal" | "InherentImpl")
        );
    let exported = attr_info["attributes"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|a| {
            let builtin = &a["Builtin"];
            builtin.get("NoMangle").is_some()
                || builtin.get("ExportName").is_some()
                || matches!(builtin.as_str(), Some("NoMangle"))
        });
    !private || exported
}

fn extract_span_from_fun_decl(fd: &Value) -> Option<(u64, u32, u32)> {
    let data = fd
        .pointer("/item_meta/span/Untagged/data")
        .or_else(|| fd.pointer("/item_meta/span/data"))?;
    let file_id = data["file_id"].as_u64()?;
    let beg_line = data.pointer("/beg/line")?.as_u64()? as u32;
    let end_line = data.pointer("/end/line")?.as_u64()? as u32;
    Some((file_id, beg_line, end_line))
}

fn resolve_elem_text(elem: &Value) -> String {
    if let Some(arr) = elem.get("Ident").and_then(Value::as_array) {
        return arr.first().and_then(Value::as_str).unwrap_or("").to_string();
    }
    if elem.get("Impl").is_some() {
        return "<impl>".to_string();
    }
    if let Some(s) = elem.as_str() {
        return s.to_string();
    }
    if let Some(obj) = elem.as_object() {
        if let Some((k, _)) = obj.iter().next() {
            return k.clone();
        }
    }
    String::new()
}

fn decode_name_node(
    node: &Value,
    cache: &mut BTreeMap<u64, String>,
) -> String {
    if let Some(idx) = node.get("Deduplicated").and_then(Value::as_u64) {
        return cache.get(&idx).cloned().unwrap_or_else(|| format!("<dedup:{idx}>"));
    }
    if let Some(arr) = node.get("Value").and_then(Value::as_array) {
        let id = arr.first().and_then(Value::as_u64);
        let obj = arr.get(1);
        let resolved = if let Some(o) = obj {
            let parent = o
                .get("parent")
                .filter(|p| !p.is_null())
                .map(|p| decode_name_node(p, cache));
            let seg = o.get("elem").map(resolve_elem_text).unwrap_or_default();
            match (parent, seg.is_empty()) {
                (Some(p), false) if !p.is_empty() => format!("{p}::{seg}"),
                (Some(_), false) => seg,
                (Some(p), true) => p,
                (None, false) => seg,
                (None, true) => String::new(),
            }
        } else {
            String::new()
        };
        if let Some(idx) = id {
            cache.insert(idx, resolved.clone());
        }
        return resolved;
    }
    if let Some(arr) = node.as_array() {
        // Legacy flat Name array fallback.
        return arr
            .iter()
            .map(resolve_elem_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("::");
    }
    String::new()
}

fn collect_fun_names(translated: &Value) -> BTreeMap<u64, String> {
    collect_item_names(translated).0
}

fn collect_item_names(
    translated: &Value,
) -> (BTreeMap<u64, String>, BTreeMap<u64, String>, BTreeMap<u64, String>) {
    let mut cache = BTreeMap::new();
    let mut funs = BTreeMap::new();
    let mut globals = BTreeMap::new();
    let mut types = BTreeMap::new();
    if let Some(items) = translated.get("item_names").and_then(Value::as_array) {
        for entry in items {
            let resolved = entry
                .get("value")
                .map(|v| decode_name_node(v, &mut cache))
                .unwrap_or_default();
            if let Some(fun_id) = entry.pointer("/key/Fun").and_then(Value::as_u64) {
                funs.insert(fun_id, resolved);
            } else if let Some(gid) = entry.pointer("/key/Global").and_then(Value::as_u64) {
                globals.insert(gid, resolved);
            } else if let Some(tid) = entry.pointer("/key/Type").and_then(Value::as_u64) {
                types.insert(tid, resolved);
            }
        }
    }
    (funs, globals, types)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetImplProvenance {
    pub decl_source_file: String,
    pub impl_digest: String,
}

fn parse_pretty_llbc_blocks(full_pretty_llbc: &str) -> BTreeMap<String, Vec<String>> {
    let mut blocks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur_name: Option<String> = None;
    let mut cur_lines: Vec<String> = Vec::new();
    for line in full_pretty_llbc.lines() {
        if let Some(rest) = line.strip_prefix("// Full name: ") {
            if let Some(name) = cur_name.take() {
                blocks
                    .entry(name)
                    .or_default()
                    .push(cur_lines.join("\n").trim().to_string());
                cur_lines.clear();
            }
            cur_name = Some(rest.trim().to_string());
            cur_lines.push(line.to_string());
        } else if cur_name.is_some() {
            cur_lines.push(line.to_string());
        }
    }
    if let Some(name) = cur_name {
        blocks
            .entry(name)
            .or_default()
            .push(cur_lines.join("\n").trim().to_string());
    }
    blocks
}

fn extract_full_span(decl: &Value) -> Option<(u64, u32, u32, u32, u32)> {
    let data = decl
        .pointer("/item_meta/span/Untagged/data")
        .or_else(|| decl.pointer("/item_meta/span/data"))?;
    let file_id = data["file_id"].as_u64()?;
    let bl = data.pointer("/beg/line")?.as_u64()? as u32;
    let bc = data.pointer("/beg/col")?.as_u64()? as u32;
    let el = data.pointer("/end/line")?.as_u64()? as u32;
    let ec = data.pointer("/end/col")?.as_u64()? as u32;
    Some((file_id, bl, bc, el, ec))
}

const TY_KIND_KEYS: &[&str] = &[
    "Adt",
    "TypeVar",
    "Literal",
    "Scalar",
    "Never",
    "Ref",
    "RawPtr",
    "TraitType",
    "DynTrait",
    "FnPtr",
    "FnDef",
    "PtrMetadata",
    "Array",
    "Slice",
    "Error",
];

fn collect_ty_dedup<'a>(val: &'a Value, out: &mut BTreeMap<u64, &'a Value>) {
    match val {
        Value::Object(map) => {
            if map.len() == 1 {
                if let Some(Value::Array(pair)) = map.get("Value") {
                    if pair.len() == 2 {
                        if let Some(did) = pair[0].as_u64() {
                            let is_ty = match &pair[1] {
                                Value::String(s) => s == "Never" || s == "Error",
                                Value::Object(inner) if inner.len() == 1 => inner
                                    .keys()
                                    .next()
                                    .is_some_and(|k| TY_KIND_KEYS.contains(&k.as_str())),
                                _ => false,
                            };
                            if is_ty {
                                out.entry(did).or_insert(&pair[1]);
                            }
                        }
                    }
                }
            }
            for child in map.values() {
                collect_ty_dedup(child, out);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_ty_dedup(child, out);
            }
        }
        _ => {}
    }
}

fn expand_ty_dedup<'a>(
    node: &'a Value,
    ty_dedup: &BTreeMap<u64, &'a Value>,
    vis_ty_dedup: &mut BTreeSet<u64>,
    fun_refs: &mut BTreeSet<u64>,
    global_refs: &mut BTreeSet<u64>,
    type_refs: &mut BTreeSet<u64>,
) {
    if let Value::Object(m) = node {
        if m.len() == 1 {
            if let Some(did) = m.get("Deduplicated").and_then(Value::as_u64) {
                if vis_ty_dedup.insert(did) {
                    if let Some(resolved) = ty_dedup.get(&did) {
                        collect_llbc_refs(
                            resolved,
                            ty_dedup,
                            vis_ty_dedup,
                            fun_refs,
                            global_refs,
                            type_refs,
                        );
                    }
                }
            }
        }
    }
}

fn collect_llbc_refs<'a>(
    val: &'a Value,
    ty_dedup: &BTreeMap<u64, &'a Value>,
    vis_ty_dedup: &mut BTreeSet<u64>,
    fun_refs: &mut BTreeSet<u64>,
    global_refs: &mut BTreeSet<u64>,
    type_refs: &mut BTreeSet<u64>,
) {
    match val {
        Value::Object(map) => {
            if let Some(fid) = map
                .get("Regular")
                .and_then(|r| r.pointer("/kind/Fun"))
                .and_then(Value::as_u64)
            {
                fun_refs.insert(fid);
            }
            if let Some(fid) = map
                .get("kind")
                .and_then(|k| k.get("Fun"))
                .and_then(Value::as_u64)
            {
                fun_refs.insert(fid);
            }
            if let Some(gid) = map
                .get("Global")
                .and_then(|g| g.as_u64().or_else(|| g.get("id").and_then(Value::as_u64)))
            {
                global_refs.insert(gid);
            }
            if let Some(tid) = map
                .get("Adt")
                .and_then(|a| a.get("id"))
                .and_then(Value::as_u64)
            {
                type_refs.insert(tid);
            }
            for (k, child) in map {
                match k.as_str() {
                    "ty" | "output" | "Slice" | "PtrMetadata" => {
                        expand_ty_dedup(
                            child,
                            ty_dedup,
                            vis_ty_dedup,
                            fun_refs,
                            global_refs,
                            type_refs,
                        );
                    }
                    "inputs" | "types" => {
                        if let Value::Array(arr) = child {
                            for elem in arr {
                                expand_ty_dedup(
                                    elem,
                                    ty_dedup,
                                    vis_ty_dedup,
                                    fun_refs,
                                    global_refs,
                                    type_refs,
                                );
                            }
                        }
                    }
                    "Ref" => {
                        if let Some(elem) = child.as_array().and_then(|a| a.get(1)) {
                            expand_ty_dedup(
                                elem,
                                ty_dedup,
                                vis_ty_dedup,
                                fun_refs,
                                global_refs,
                                type_refs,
                            );
                        }
                    }
                    "RawPtr" | "Array" => {
                        if let Some(elem) = child.as_array().and_then(|a| a.first()) {
                            expand_ty_dedup(
                                elem,
                                ty_dedup,
                                vis_ty_dedup,
                                fun_refs,
                                global_refs,
                                type_refs,
                            );
                        }
                    }
                    _ => {}
                }
                collect_llbc_refs(child, ty_dedup, vis_ty_dedup, fun_refs, global_refs, type_refs);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_llbc_refs(child, ty_dedup, vis_ty_dedup, fun_refs, global_refs, type_refs);
            }
        }
        _ => {}
    }
}

/// Compute a declaration-scoped, canonical SHA-256 provenance digest over the
/// target declaration and its reachable local functions, global initializers,
/// and ADT definitions in Charon LLBC (paired with `--include-safety
/// --hide-storage-statements` pretty-print output).
pub fn compute_llbc_target_provenance(
    llbc_json: &Value,
    full_pretty_llbc: &str,
    base_dir: &Path,
    canon_repo_root: &Path,
    crate_ident: &str,
    target_rel_path: &str,
) -> Option<TargetImplProvenance> {
    let translated = &llbc_json["translated"];
    let (fun_names, global_names, type_names) = collect_item_names(translated);
    let mut fun_decls = BTreeMap::new();
    if let Some(arr) = translated["fun_decls"].as_array() {
        for fd in arr.iter().filter(|v| !v.is_null()) {
            if let Some(id) = fd["def_id"].as_u64() {
                fun_decls.insert(id, fd);
            }
        }
    }
    let mut global_decls = BTreeMap::new();
    if let Some(arr) = translated["global_decls"].as_array() {
        for gd in arr.iter().filter(|v| !v.is_null()) {
            if let Some(id) = gd["def_id"].as_u64() {
                global_decls.insert(id, gd);
            }
        }
    }
    let mut type_decls = BTreeMap::new();
    if let Some(arr) = translated["type_decls"].as_array() {
        for td in arr.iter().filter(|v| !v.is_null()) {
            if let Some(id) = td["def_id"].as_u64() {
                type_decls.insert(id, td);
            }
        }
    }

    let mut file_map: BTreeMap<u64, String> = BTreeMap::new();
    if let Some(files) = translated["files"].as_array() {
        for f in files {
            let Some(fid) = f["id"].as_u64() else {
                continue;
            };
            let Some(local_raw) = f.pointer("/name/Local").and_then(Value::as_str) else {
                continue;
            };
            let p = Path::new(local_raw);
            let cands = if p.is_absolute() {
                vec![p.to_path_buf()]
            } else {
                vec![base_dir.join(p), canon_repo_root.join(p)]
            };
            for cand in cands {
                if let Ok(canon) = fs::canonicalize(&cand) {
                    if canon.starts_with(canon_repo_root) && canon.is_file() {
                        if let Ok(rel) = canon.strip_prefix(canon_repo_root) {
                            file_map.insert(fid, rel.to_string_lossy().replace('\\', "/"));
                            break;
                        }
                    }
                }
            }
        }
    }

    let qualified_target = format!("{crate_ident}::{target_rel_path}");
    let root_matches: Vec<u64> = fun_decls
        .iter()
        .filter_map(|(id, fd)| {
            if fd["item_meta"]["is_local"].as_bool() == Some(true)
                && fun_names.get(id).map(String::as_str) == Some(qualified_target.as_str())
            {
                Some(*id)
            } else {
                None
            }
        })
        .collect();
    if root_matches.len() != 1 {
        return None;
    }
    let root_id = root_matches[0];
    let root_span = extract_full_span(fun_decls[&root_id])?;
    let decl_source_file = file_map.get(&root_span.0)?.clone();

    let pretty_blocks = parse_pretty_llbc_blocks(full_pretty_llbc);
    let mut ty_dedup: BTreeMap<u64, &Value> = BTreeMap::new();
    collect_ty_dedup(translated, &mut ty_dedup);

    let mut vis_funs = BTreeSet::new();
    let mut vis_globals = BTreeSet::new();
    let mut vis_types = BTreeSet::new();
    let mut vis_ty_dedup = BTreeSet::new();
    let mut fun_q = VecDeque::new();
    let mut global_q = VecDeque::new();
    let mut type_q = VecDeque::new();
    fun_q.push_back(root_id);

    let mut fun_entries: BTreeMap<String, Value> = BTreeMap::new();
    let mut global_entries: BTreeMap<String, Value> = BTreeMap::new();
    let mut type_entries: BTreeMap<String, Value> = BTreeMap::new();

    while !fun_q.is_empty() || !global_q.is_empty() || !type_q.is_empty() {
        while let Some(fid) = fun_q.pop_front() {
            if !vis_funs.insert(fid) {
                continue;
            }
            let Some(fd) = fun_decls.get(&fid) else {
                continue;
            };
            if fd["item_meta"]["is_local"].as_bool() != Some(true) {
                continue;
            }
            let name = fun_names.get(&fid)?.clone();
            let (file_id, bl, bc, el, ec) = extract_full_span(fd)?;
            let rel_file = file_map.get(&file_id)?.clone();
            let blocks = pretty_blocks.get(&name)?;
            fun_entries.insert(
                name.clone(),
                serde_json::json!({
                    "name": name,
                    "file": rel_file,
                    "span": [bl, bc, el, ec],
                    "blocks": blocks,
                }),
            );
            let (mut frefs, mut grefs, mut trefs) =
                (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
            collect_llbc_refs(
                &fd["signature"],
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut frefs,
                &mut grefs,
                &mut trefs,
            );
            collect_llbc_refs(
                &fd["body"],
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut frefs,
                &mut grefs,
                &mut trefs,
            );
            fun_q.extend(frefs);
            global_q.extend(grefs);
            type_q.extend(trefs);
        }
        while let Some(gid) = global_q.pop_front() {
            if !vis_globals.insert(gid) {
                continue;
            }
            let Some(gd) = global_decls.get(&gid) else {
                continue;
            };
            if gd["item_meta"]["is_local"].as_bool() != Some(true) {
                continue;
            }
            let name = global_names.get(&gid)?.clone();
            let (file_id, bl, bc, el, ec) = extract_full_span(gd)?;
            let rel_file = file_map.get(&file_id)?.clone();
            let blocks = pretty_blocks.get(&name)?;
            global_entries.insert(
                name.clone(),
                serde_json::json!({
                    "name": name,
                    "file": rel_file,
                    "span": [bl, bc, el, ec],
                    "blocks": blocks,
                }),
            );
            if let Some(init_id) = gd["init"].as_u64() {
                fun_q.push_back(init_id);
            }
            let (mut frefs, mut grefs, mut trefs) =
                (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
            collect_llbc_refs(
                &gd["ty"],
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut frefs,
                &mut grefs,
                &mut trefs,
            );
            collect_llbc_refs(
                &gd["value"],
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut frefs,
                &mut grefs,
                &mut trefs,
            );
            fun_q.extend(frefs);
            global_q.extend(grefs);
            type_q.extend(trefs);
        }
        while let Some(tid) = type_q.pop_front() {
            if !vis_types.insert(tid) {
                continue;
            }
            let Some(td) = type_decls.get(&tid) else {
                continue;
            };
            if td["item_meta"]["is_local"].as_bool() != Some(true) {
                continue;
            }
            let name = type_names.get(&tid)?.clone();
            let (file_id, bl, bc, el, ec) = extract_full_span(td)?;
            let rel_file = file_map.get(&file_id)?.clone();
            let blocks = pretty_blocks.get(&name)?;
            type_entries.insert(
                name.clone(),
                serde_json::json!({
                    "name": name,
                    "file": rel_file,
                    "span": [bl, bc, el, ec],
                    "blocks": blocks,
                }),
            );
            let (mut frefs, mut grefs, mut trefs) =
                (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
            collect_llbc_refs(
                &td["kind"],
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut frefs,
                &mut grefs,
                &mut trefs,
            );
            fun_q.extend(frefs);
            global_q.extend(grefs);
            type_q.extend(trefs);
        }
    }

    let payload = serde_json::json!({
        "funs": fun_entries,
        "globals": global_entries,
        "types": type_entries,
    });
    Some(TargetImplProvenance {
        decl_source_file,
        impl_digest: sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default()),
    })
}

/// `impl` block functions the pinned Aeneas backend models, keyed by the module
/// path Charon prints before `<impl>` (its `rust_fun` and `rust_trait_impl`
/// declarations).
const MODELED_IMPL_METHODS: &[(&str, &[&str])] = &[
    (
        "core::option",
        &[
            "expect", "is_none", "is_some", "is_some_and", "map", "ok_or", "take", "unwrap",
            "unwrap_or",
        ],
    ),
    (
        "core::result",
        &["expect", "is_ok", "map", "map_err", "unwrap", "unwrap_or"],
    ),
    (
        "alloc::vec",
        &[
            "clone", "deref", "deref_mut", "extend_from_slice", "from", "index", "index_mut",
            "insert", "into_iter", "is_empty", "len", "new", "push", "resize", "with_capacity",
        ],
    ),
    ("alloc::vec::into_iter", &["next"]),
    ("alloc::slice", &["into_vec", "to_vec"]),
    ("alloc::boxed", &["as_mut", "clone", "deref", "deref_mut", "eq"]),
    (
        "core::slice",
        &[
            "chunks_exact", "contains", "copy_from_slice", "fill", "get", "get_mut", "into_iter",
            "is_empty", "iter", "iter_mut", "len", "reverse", "split_at", "split_at_mut", "swap",
        ],
    ),
    ("core::slice::iter", &["next"]),
    (
        "core::array",
        &[
            "as_mut", "as_mut_slice", "as_ref", "as_slice", "clone", "index", "index_mut",
            "into_iter",
        ],
    ),
    ("core::iter::range", &["next"]),
    ("core::iter::traits::collect", &["into_iter"]),
];

fn classify_opaque_symbol(name: &str) -> OpaqueKind {
    // Unsafe / UB-capable std primitives MUST ALWAYS block Aeneas confirmation.
    const UNSAFE_MARKERS: &[&str] = &[
        "get_unchecked",
        "unwrap_unchecked",
        "unreachable_unchecked",
        "transmute",
        "from_raw_parts",
        "from_raw",
        "as_ptr",
        "as_mut_ptr",
        "offset",
        "add_unchecked",
        "sub_unchecked",
        "core::ptr::",
        "std::ptr::",
        "core::mem::forget",
        "core::mem::zeroed",
        "core::mem::uninitialized",
        "MaybeUninit",
        "ManuallyDrop",
        "assume_init",
        "raw_vec",
    ];
    if UNSAFE_MARKERS.iter().any(|m| name.contains(m)) {
        return OpaqueKind::UnsafeStdPrimitive;
    }
    const MODELED_MARKERS: &[&str] = &[
        "core::slice::index",
        "core::ops::index",
        "core::ops::range",
        "core::num::",
        "core::option::Option",
        "core::result::Result",
        "core::cmp::",
        "core::clone::",
        "core::default::",
        "core::convert::",
        "alloc::vec::Vec",
        "alloc::boxed::Box",
    ];
    if MODELED_MARKERS.iter().any(|m| name.contains(m)) {
        return OpaqueKind::ModeledPrimitive;
    }
    if let Some((module, method)) = name.split_once("::<impl>::") {
        if MODELED_IMPL_METHODS
            .iter()
            .any(|(m, methods)| *m == module && methods.contains(&method))
        {
            return OpaqueKind::ModeledPrimitive;
        }
    }
    OpaqueKind::UnresolvedExternal
}

fn walk_body_value(
    val: &Value,
    callees: &mut BTreeSet<u64>,
    has_loop: &mut bool,
    has_unsafe: &mut bool,
    has_dyn: &mut bool,
    unresolved_dispatch: &mut bool,
) {
    match val {
        Value::Object(map) => {
            if map.contains_key("Loop") {
                *has_loop = true;
            }
            if map.contains_key("DynTrait") || map.contains_key("TraitObject") {
                *has_dyn = true;
            }
            if let Some(s) = map.get("safety").and_then(Value::as_str) {
                if s == "Unsafe" {
                    *has_unsafe = true;
                }
            }
            if let Some(func) = map.get("func") {
                if let Some(fun_id) = func.pointer("/Regular/kind/Fun").and_then(Value::as_u64) {
                    callees.insert(fun_id);
                } else {
                    // `Dynamic` calls through a function pointer or trait object.
                    // `Regular/kind/Trait`, and any shape not known here, name no
                    // single body either, so the walk cannot follow it.
                    if func.get("Dynamic").is_some() {
                        *has_dyn = true;
                    }
                    *unresolved_dispatch = true;
                }
            }
            for child in map.values() {
                walk_body_value(
                    child,
                    callees,
                    has_loop,
                    has_unsafe,
                    has_dyn,
                    unresolved_dispatch,
                );
            }
        }
        Value::Array(arr) => {
            for child in arr {
                walk_body_value(
                    child,
                    callees,
                    has_loop,
                    has_unsafe,
                    has_dyn,
                    unresolved_dispatch,
                );
            }
        }
        _ => {}
    }
}

fn walk_llbc_reachable(
    llbc_json: &Value,
    crate_ident: &str,
    rel_sym: &str,
    is_qualified: bool,
) -> LlbcWalkResult {
    let translated = &llbc_json["translated"];
    let names = collect_fun_names(translated);
    let mut decls: BTreeMap<u64, &Value> = BTreeMap::new();
    if let Some(arr) = translated["fun_decls"].as_array() {
        for fd in arr.iter().filter(|v| !v.is_null()) {
            if let Some(id) = fd["def_id"].as_u64() {
                decls.insert(id, fd);
            }
        }
    }

    let qualified_target = format!("{crate_ident}::{rel_sym}");
    let suffix = format!("::{rel_sym}");
    let matches: Vec<(u64, String)> = decls
        .iter()
        .filter_map(|(id, fd)| {
            if fd["item_meta"]["is_local"].as_bool() != Some(true) {
                return None;
            }
            let n = names.get(id).map(String::as_str).unwrap_or("");
            let hit = if is_qualified {
                n == qualified_target
            } else {
                n == qualified_target || n.ends_with(&suffix)
            };
            if hit {
                Some((*id, n.to_string()))
            } else {
                None
            }
        })
        .collect();

    if matches.len() > 1 {
        let mut cands: Vec<String> = matches.into_iter().map(|(_, n)| n).collect();
        cands.sort();
        return LlbcWalkResult {
            target_found: false,
            ambiguous_candidates: cands,
            resolved_rel_path: None,
            root_span: None,
            reachable_opaques: Vec::new(),
            has_unsafe_sig: false,
            has_unsafe_body: false,
            has_dyn_dispatch: false,
            has_interior_mut: false,
            unresolved_dispatch: false,
            loop_obs: Obs::Incomplete {
                reason: IncompleteReason::SymbolNotFoundInLlbc,
            },
            fan_in_obs: Obs::Incomplete {
                reason: IncompleteReason::TargetSliceOnly,
            },
            externally_reachable: true,
        };
    }

    let Some((root_id, matched_name)) = matches.into_iter().next() else {
        return LlbcWalkResult {
            target_found: false,
            ambiguous_candidates: Vec::new(),
            resolved_rel_path: None,
            root_span: None,
            reachable_opaques: Vec::new(),
            has_unsafe_sig: false,
            has_unsafe_body: false,
            has_dyn_dispatch: false,
            has_interior_mut: false,
            unresolved_dispatch: false,
            loop_obs: Obs::Incomplete {
                reason: IncompleteReason::SymbolNotFoundInLlbc,
            },
            fan_in_obs: Obs::Incomplete {
                reason: IncompleteReason::TargetSliceOnly,
            },
            externally_reachable: true,
        };
    };
    let root_span = decls.get(&root_id).and_then(|fd| extract_span_from_fun_decl(fd));
    let resolved_rel_path = matched_name
        .strip_prefix(&format!("{crate_ident}::"))
        .unwrap_or(&matched_name)
        .to_string();

    // Closures, function items and local trait impls handed to a callee run
    // through that callee, so their methods are reachable too.
    let mut trait_ref_dedup = BTreeMap::new();
    collect_trait_ref_dedup(llbc_json, &mut trait_ref_dedup);
    let local_impl_methods: BTreeMap<u64, Vec<u64>> = translated["trait_impls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|ti| ti["item_meta"]["is_local"].as_bool() == Some(true))
        .filter_map(|ti| {
            let methods = ti["methods"]
                .as_array()?
                .iter()
                .filter_map(|m| m.pointer("/skip_binder/id").and_then(Value::as_u64))
                .collect();
            Some((ti["def_id"].as_u64()?, methods))
        })
        .collect();

    let type_names = collect_item_names(translated).2;
    let type_decls: BTreeMap<u64, &Value> = translated["type_decls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|td| Some((td["def_id"].as_u64()?, td)))
        .collect();
    let mut ty_dedup = BTreeMap::new();
    collect_ty_dedup(llbc_json, &mut ty_dedup);
    let mut vis_ty_dedup = BTreeSet::new();
    let mut type_refs = BTreeSet::new();

    // Walk ONLY reachable call edges starting from `root_id` (ignoring uncalled siblings!).
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut edges: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    let mut reachable_opaques = Vec::new();
    let mut seen_opaque = BTreeSet::new();
    let mut has_unsafe_sig = false;
    let mut has_unsafe_body = false;
    let mut has_dyn_dispatch = false;
    let mut unresolved_dispatch = false;
    let mut has_loops = false;

    queue.push_back(root_id);
    while let Some(id) = queue.pop_front() {
        if !visited.insert(id) {
            continue;
        }
        let Some(fd) = decls.get(&id) else {
            let sym_name = names.get(&id).cloned().unwrap_or_else(|| format!("fun_{id}"));
            if seen_opaque.insert(sym_name.clone()) {
                reachable_opaques.push(ReachableOpaque {
                    kind: classify_opaque_symbol(&sym_name),
                    symbol: sym_name,
                });
            }
            continue;
        };

        if fd["signature"]["is_unsafe"].as_bool() == Some(true) {
            if id == root_id {
                has_unsafe_sig = true;
            } else {
                has_unsafe_body = true;
            }
        }

        for part in [&fd["signature"], &fd["body"]] {
            collect_llbc_refs(
                part,
                &ty_dedup,
                &mut vis_ty_dedup,
                &mut BTreeSet::new(),
                &mut BTreeSet::new(),
                &mut type_refs,
            );
        }

        let body = &fd["body"];
        let opacity = fd["item_meta"]["opacity"].as_str().unwrap_or("Transparent");
        let is_opaque = body.is_null()
            || body.as_str() == Some("Opaque")
            || body.get("Opaque").is_some()
            || opacity != "Transparent";
        if is_opaque {
            let sym_name = names.get(&id).cloned().unwrap_or_else(|| format!("fun_{id}"));
            if seen_opaque.insert(sym_name.clone()) {
                reachable_opaques.push(ReachableOpaque {
                    kind: classify_opaque_symbol(&sym_name),
                    symbol: sym_name,
                });
            }
            continue;
        }

        let mut callees = BTreeSet::new();
        walk_body_value(
            body,
            &mut callees,
            &mut has_loops,
            &mut has_unsafe_body,
            &mut has_dyn_dispatch,
            &mut unresolved_dispatch,
        );
        let mut impls = BTreeSet::new();
        collect_impl_refs(body, &trait_ref_dedup, &mut BTreeSet::new(), &mut impls);
        for methods in impls.iter().filter_map(|i| local_impl_methods.get(i)) {
            callees.extend(methods);
        }
        for c in &callees {
            if !visited.contains(c) {
                queue.push_back(*c);
            }
        }
        edges.insert(id, callees);
    }

    // Check self-recursion or mutual-recursion SCC containing root_id.
    let mut is_recursive = false;
    let mut in_mutual_rec_scc = false;
    if let Some(root_callees) = edges.get(&root_id) {
        if root_callees.contains(&root_id) {
            is_recursive = true;
        }
        // BFS from root's callees back to root.
        let mut r_vis = BTreeSet::new();
        let mut r_q: VecDeque<u64> = root_callees.iter().copied().collect();
        while let Some(cur) = r_q.pop_front() {
            if cur == root_id {
                is_recursive = true;
                if cur != *root_callees.iter().next().unwrap_or(&root_id) || root_callees.len() > 1 || !r_vis.is_empty() {
                    in_mutual_rec_scc = true;
                }
                break;
            }
            if !r_vis.insert(cur) {
                continue;
            }
            if let Some(nexts) = edges.get(&cur) {
                for n in nexts {
                    r_q.push_back(*n);
                }
            }
        }
    }

    // Interior mutability sits in the types: follow every local ADT the walked
    // signatures and bodies mention down to the `std` cells and locks.
    let mut has_interior_mut = false;
    let mut pending: Vec<u64> = type_refs.iter().copied().collect();
    while let Some(tid) = pending.pop() {
        let decl = type_decls.get(&tid);
        if let Some(td) = decl.filter(|td| td["item_meta"]["is_local"].as_bool() == Some(true)) {
            let mut fields = BTreeSet::new();
            collect_llbc_refs(
                &td["kind"],
                &ty_dedup,
                &mut BTreeSet::new(),
                &mut BTreeSet::new(),
                &mut BTreeSet::new(),
                &mut fields,
            );
            pending.extend(fields.into_iter().filter(|f| type_refs.insert(*f)));
        } else if type_names.get(&tid).is_some_and(|n| is_interior_mutable_std_type(n)) {
            has_interior_mut = true;
        }
    }

    // A target-rooted Pass B slice follows outgoing edges only, so it cannot
    // establish complete crate-level fan-in for nonrecursive helpers.
    LlbcWalkResult {
        target_found: true,
        ambiguous_candidates: Vec::new(),
        resolved_rel_path: Some(resolved_rel_path),
        root_span,
        reachable_opaques,
        has_unsafe_sig,
        has_unsafe_body,
        has_dyn_dispatch,
        has_interior_mut,
        unresolved_dispatch,
        loop_obs: Obs::Complete(LoopFacts {
            has_loops,
            is_recursive,
            in_mutual_rec_scc,
        }),
        fan_in_obs: Obs::Incomplete {
            reason: IncompleteReason::TargetSliceOnly,
        },
        externally_reachable: decls
            .get(&root_id)
            .is_none_or(|fd| is_externally_reachable(fd)),
    }
}

fn is_interior_mutable_std_type(name: &str) -> bool {
    let from_std = ["core::", "std::", "alloc::"]
        .iter()
        .any(|prefix| name.starts_with(prefix));
    let last = name.rsplit("::").next().unwrap_or(name);
    from_std
        && (last.starts_with("Atomic")
            || matches!(
                last,
                "Cell"
                    | "RefCell"
                    | "UnsafeCell"
                    | "OnceCell"
                    | "LazyCell"
                    | "Mutex"
                    | "RwLock"
                    | "Once"
                    | "OnceLock"
                    | "LazyLock"
            ))
}

/// Trait references are deduplicated separately from types; theirs are the
/// values carrying a `trait_decl_ref`.
fn collect_trait_ref_dedup<'a>(val: &'a Value, out: &mut BTreeMap<u64, &'a Value>) {
    if let Some([id, value]) = val.get("Value").and_then(Value::as_array).map(Vec::as_slice) {
        if let (Some(id), Some(_)) = (id.as_u64(), value.get("trait_decl_ref")) {
            out.entry(id).or_insert(value);
        }
    }
    match val {
        Value::Object(map) => map.values().for_each(|v| collect_trait_ref_dedup(v, out)),
        Value::Array(arr) => arr.iter().for_each(|v| collect_trait_ref_dedup(v, out)),
        _ => {}
    }
}

/// Ids of the trait impls a body refers to, directly or through a trait ref.
fn collect_impl_refs<'a>(
    val: &'a Value,
    trait_refs: &BTreeMap<u64, &'a Value>,
    expanded: &mut BTreeSet<u64>,
    impls: &mut BTreeSet<u64>,
) {
    match val {
        Value::Object(map) => {
            if let Some(id) = val.pointer("/TraitImpl/id").and_then(Value::as_u64) {
                impls.insert(id);
            }
            if let Some(refs) = map.get("trait_refs").and_then(Value::as_array) {
                for reference in refs {
                    let resolved = reference
                        .pointer("/skip_binder/Deduplicated")
                        .and_then(Value::as_u64)
                        .filter(|id| expanded.insert(*id))
                        .and_then(|id| trait_refs.get(&id));
                    if let Some(resolved) = resolved {
                        collect_impl_refs(resolved, trait_refs, expanded, impls);
                    }
                }
            }
            for child in map.values() {
                collect_impl_refs(child, trait_refs, expanded, impls);
            }
        }
        Value::Array(arr) => {
            for child in arr {
                collect_impl_refs(child, trait_refs, expanded, impls);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pass_c_checks(
    canon_root: &Path,
    cfg: &ProveRsConfig,
    cargo_bin: &Path,
    resolved: &ResolvedCargoTarget,
    features: &[String],
    target_rel_path: &str,
    target_exact: bool,
    llbc_confirmed_target: bool,
    has_dyn_or_unresolved: bool,
    target_dir: &Path,
    base_envs: &[(&str, &str)],
    timeout_secs: u64,
    mut incomplete_reasons: Vec<IncompleteReason>,
) -> (CheckEvidence, Option<MirCallers>) {
    let run_emit = |opt_level: &str, extra_name: &str| -> Result<()> {
        let mut args = vec![
            "rustc".to_string(),
            "--manifest-path".to_string(),
            resolved.manifest_path.display().to_string(),
            "--package".to_string(),
            resolved.pkg_name.clone(),
        ];
        if !features.is_empty() {
            args.push("--features".to_string());
            args.push(features.join(","));
        }
        args.extend(resolved.target.cargo_args());
        args.extend([
            "--".to_string(),
            "--emit=mir,llvm-ir".to_string(),
            "-C".to_string(),
            "overflow-checks=on".to_string(),
            "-C".to_string(),
            format!("opt-level={opt_level}"),
            "-C".to_string(),
            "codegen-units=1".to_string(),
            "-C".to_string(),
            format!("extra-filename=-{extra_name}"),
        ]);
        let out = execute_trusted_repo_tool(
            canon_root,
            cfg,
            cargo_bin,
            &args,
            &resolved.pkg_dir,
            base_envs,
            timeout_secs,
            MAX_TOOL_OUTPUT_BYTES,
            &format!("cargo rustc -O{opt_level}"),
        )?;
        if !out.success {
            return Err(VerifyError::CommandFailed {
                step: format!("cargo rustc -O{opt_level}"),
                detail: first_non_empty_line(&out.stderr, &out.stdout),
            });
        }
        Ok(())
    };

    if let Err(e) = run_emit("0", "o0") {
        incomplete_reasons.push(IncompleteReason::PassCFailed {
            detail: e.to_string(),
        });
        return (
            CheckEvidence {
                known_mir_and_attributed: CheckKindCounts::default(),
                surviving_opt_checks: CheckKindCounts::default(),
                unattributed_caller_panics: 0,
                mir_complete: false,
                opt_elision_complete: false,
                llvm_symbol_state: LlvmSymbolState::Skipped,
                incomplete_reasons,
            },
            None,
        );
    }
    let debug_dir = target_dir.join("debug");
    let mir_text = find_latest_artifact(&debug_dir, "-o0", "mir")
        .and_then(|p| read_bounded_file(&p, MAX_ARTIFACT_BYTES).ok())
        .and_then(|b| String::from_utf8(b).ok());

    let (census, mir_fan_in) = match mir_text {
        Some(text) => {
            let census =
                parse_mir_checks(&text, target_rel_path, target_exact, llbc_confirmed_target);
            let fi = census
                .unique_name()
                .filter(|_| census.all_closed)
                .map(|uname| MirCallers {
                    direct: count_mir_callers(&text, uname),
                    taken_as_value: mir_takes_as_value(&text, uname),
                });
            (census, fi)
        }
        None => (MirCensus::default(), None),
    };
    let unique_mir_name = census.unique_name().map(str::to_string);
    let MirCensus {
        counts: known_mir_and_attributed,
        matched_bodies,
        all_closed: mir_closed,
        unanalyzed,
    } = census;
    let mir_complete = matched_bodies.len() == 1
        && mir_closed
        && unanalyzed.is_empty()
        && !has_dyn_or_unresolved;
    if !unanalyzed.is_empty() {
        incomplete_reasons.push(IncompleteReason::UnanalyzedCallee {
            callees: unanalyzed.into_iter().take(MAX_REPORTED_CALLEES).collect(),
        });
    }
    if matched_bodies.is_empty() {
        incomplete_reasons.push(IncompleteReason::MirSymbolNotFound);
    } else if matched_bodies.len() > 1 {
        incomplete_reasons.push(IncompleteReason::AmbiguousSymbol {
            candidates: matched_bodies,
        });
    } else if !mir_closed {
        incomplete_reasons.push(IncompleteReason::MirBodyUnclosed);
    }

    if let Err(e) = run_emit("2", "o2") {
        incomplete_reasons.push(IncompleteReason::PassCFailed {
            detail: e.to_string(),
        });
        return (
            CheckEvidence {
                known_mir_and_attributed,
                surviving_opt_checks: CheckKindCounts::default(),
                unattributed_caller_panics: 0,
                mir_complete,
                opt_elision_complete: false,
                llvm_symbol_state: LlvmSymbolState::NotFound,
                incomplete_reasons,
            },
            mir_fan_in,
        );
    }

    let crate_ident = resolved.crate_ident.as_str();
    // Preserve canonical module path for LLVM v0 mangling even when rustc
    // emitted a trimmed free-function MIR header without module prefixes.
    let llvm_rel = if target_exact {
        target_rel_path
    } else {
        unique_mir_name.as_deref().unwrap_or(target_rel_path)
    };
    let ll_text = find_latest_artifact(&debug_dir, "-o2", "ll")
        .and_then(|p| read_bounded_file(&p, MAX_ARTIFACT_BYTES).ok())
        .and_then(|b| String::from_utf8(b).ok());
    let (surviving_opt_checks, unattributed_caller_panics, llvm_symbol_state) = match ll_text {
        Some(text) => parse_llvm_checks(&text, crate_ident, llvm_rel),
        None => (CheckKindCounts::default(), 0, LlvmSymbolState::NotFound),
    };

    let opt_elision_complete = llvm_symbol_state == LlvmSymbolState::Emitted;
    if !opt_elision_complete {
        incomplete_reasons.push(match llvm_symbol_state {
            LlvmSymbolState::InlinedOnly => IncompleteReason::LlvmSymbolInlinedOnly,
            LlvmSymbolState::Ambiguous => IncompleteReason::AmbiguousMonomorphization,
            _ => IncompleteReason::LlvmSymbolNotFound,
        });
    }

    (
        CheckEvidence {
            known_mir_and_attributed,
            surviving_opt_checks,
            unattributed_caller_panics,
            mir_complete,
            opt_elision_complete,
            llvm_symbol_state,
            incomplete_reasons,
        },
        mir_fan_in,
    )
}

fn find_latest_artifact(debug_dir: &Path, marker: &str, ext: &str) -> Option<PathBuf> {
    let mut matches: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut stack = vec![debug_dir.join("deps"), debug_dir.join("build")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() || p.extension().and_then(|e| e.to_str()) != Some(ext) {
                continue;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.contains(marker) {
                continue;
            }
            let mtime = ent
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            matches.push((mtime, p));
        }
    }
    matches.sort_by_key(|(t, _)| *t);
    matches.pop().map(|(_, p)| p)
}

/// The `core` failure entry points behind range slicing and length checks:
/// `slice_*_fail` and `len_mismatch_fail`, mangled or not.
fn calls_bounds_failure(text: &str) -> bool {
    text.contains("len_mismatch_fail")
        || text.match_indices("slice_").any(|(start, _)| {
            let ident_len = text[start..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            text[start..start + ident_len].contains("_fail")
        })
}

fn bump_kind_for_text(counts: &mut CheckKindCounts, text: &str) {
    let lower = text.to_ascii_lowercase();
    if lower.contains("unwrap_failed")
        || lower.contains("expect_failed")
        || lower.contains("::unwrap(")
        || lower.contains("::unwrap_err(")
        || lower.contains("::expect(")
        || lower.contains("::expect_err(")
    {
        counts.unwrap_or_expect = counts.unwrap_or_expect.saturating_add(1);
    } else if lower.contains("panic_bounds_check")
        || lower.contains("index out of bounds")
        || lower.contains("bounds_check")
        || calls_bounds_failure(&lower)
    {
        counts.bounds = counts.bounds.saturating_add(1);
    } else if lower.contains("divide by zero")
        || lower.contains("divisor of zero")
        || lower.contains("remainder of zero")
        || (lower.contains("by zero")
            && (lower.contains("divide") || lower.contains("remainder")))
        || lower.contains("div_zero")
        || lower.contains("rem_zero")
        || lower.contains("div_by_zero")
        || lower.contains("rem_by_zero")
    {
        counts.div_by_zero = counts.div_by_zero.saturating_add(1);
    } else if lower.contains("panic_any")
        || lower.contains("panic_fmt")
        || lower.contains("begin_panic")
        || lower.contains("panic_explicit")
        || lower.contains("panic_display")
        || lower.contains("panic_nounwind")
        || lower.contains("panic_cannot_unwind")
        || lower.contains("core::panicking::panic(")
        || lower.contains("std::panicking::")
    {
        counts.explicit_panic = counts.explicit_panic.saturating_add(1);
    } else if lower.contains("overflow")
        || lower.contains("shift left")
        || lower.contains("shift right")
    {
        counts.overflow = counts.overflow.saturating_add(1);
    } else {
        counts.other = counts.other.saturating_add(1);
    }
}

fn strip_generic_args(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if brace_depth > 0 {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
            }
            i += 1;
            continue;
        }
        if ch == '-' && i + 1 < chars.len() && chars[i + 1] == '>' {
            if angle_depth == 0 {
                out.push('-');
                out.push('>');
            }
            i += 2;
            continue;
        }
        if angle_depth == 0
            && ch == ':'
            && i + 2 < chars.len()
            && chars[i + 1] == ':'
            && chars[i + 2] == '<'
        {
            angle_depth = 1;
            i += 3;
            continue;
        }
        if ch == '{' && angle_depth > 0 {
            brace_depth = 1;
            i += 1;
            continue;
        }
        if ch == '<' {
            angle_depth += 1;
            i += 1;
            continue;
        }
        if ch == '>' && angle_depth > 0 {
            angle_depth -= 1;
            i += 1;
            continue;
        }
        if angle_depth == 0 {
            out.push(ch);
        }
        i += 1;
    }
    out
}

/// The callee of a MIR call terminator as written, generic arguments included.
fn mir_callee_path(stripped_trimmed: &str) -> &str {
    let chars: Vec<(usize, char)> = stripped_trimmed.char_indices().collect();

    // Pass 1: split off `<destination> = ` only at balanced delimiter depth 0
    // before any top-level `->` terminator, so parenthesized LHS places like
    // `(*_1) = Option::<u32>::unwrap(copy _2)` keep their callee intact.
    let mut angle_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut assign_end: Option<usize> = None;
    let mut i = 0;
    while i < chars.len() {
        let (byte_idx, ch) = chars[i];
        if brace_depth > 0 {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
            }
            i += 1;
            continue;
        }
        if ch == '-' && i + 1 < chars.len() && chars[i + 1].1 == '>' {
            if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                break;
            }
            i += 2;
            continue;
        }
        match ch {
            '{' => brace_depth = 1,
            '<' => angle_depth += 1,
            '>' if angle_depth > 0 => angle_depth -= 1,
            '(' => paren_depth += 1,
            ')' if paren_depth > 0 => paren_depth -= 1,
            '[' => bracket_depth += 1,
            ']' if bracket_depth > 0 => bracket_depth -= 1,
            '=' if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                let prev = i.checked_sub(1).map(|p| chars[p].1);
                let next = chars.get(i + 1).map(|&(_, c)| c);
                let is_assign = !matches!(prev, Some('=' | '!' | '<' | '>'))
                    && !matches!(next, Some('=' | '>'));
                if is_assign {
                    assign_end = Some(byte_idx + ch.len_utf8());
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let rhs = stripped_trimmed[assign_end.unwrap_or(0)..].trim();
    let rhs_chars: Vec<(usize, char)> = rhs.char_indices().collect();

    // Pass 2: locate the call argument list `(` at balanced depth 0 on the RHS,
    // treating `->` as a two-character arrow token so return types inside
    // generic args (`fn() -> (u32, u32)`) never close generic nesting early.
    angle_depth = 0;
    paren_depth = 0;
    bracket_depth = 0;
    brace_depth = 0;
    let mut call_paren: Option<usize> = None;
    let mut j = 0;
    while j < rhs_chars.len() {
        let (byte_idx, ch) = rhs_chars[j];
        if brace_depth > 0 {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth -= 1;
            }
            j += 1;
            continue;
        }
        if ch == '-' && j + 1 < rhs_chars.len() && rhs_chars[j + 1].1 == '>' {
            j += 2;
            continue;
        }
        match ch {
            '{' => brace_depth = 1,
            '<' => angle_depth += 1,
            '>' if angle_depth > 0 => angle_depth -= 1,
            '[' => bracket_depth += 1,
            ']' if bracket_depth > 0 => bracket_depth -= 1,
            '(' => {
                if angle_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    call_paren = Some(byte_idx);
                    break;
                }
                paren_depth += 1;
            }
            ')' if paren_depth > 0 => paren_depth -= 1,
            _ => {}
        }
        j += 1;
    }

    let end = call_paren.unwrap_or(rhs.len());
    rhs[..end].trim()
}

/// Split `<Self as Trait>::method` into its three parts.
fn split_qualified_call(path: &str) -> Option<(&str, &str, &str)> {
    let inner = path.strip_prefix('<')?;
    let bytes = inner.as_bytes();
    let mut depth = 0usize;
    let mut as_at = None;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b'>' if depth == 0 => {
                let as_at = as_at?;
                let method = inner[i + 1..].strip_prefix("::")?;
                return Some((&inner[..as_at], &inner[as_at + 4..i], method));
            }
            b'>' | b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b' ' if depth == 0 && inner[i..].starts_with(" as ") => as_at = Some(i),
            _ => {}
        }
    }
    None
}

const PRIMITIVE_TYPE_WORDS: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64", "mut", "const",
];

/// `std` types whose destructors run no caller-supplied code of their own.
const STD_TYPE_WORDS: &[&str] = &[
    "std", "core", "alloc", "vec", "string", "boxed", "option", "result", "collections", "array",
    "slice", "ops", "Vec", "String", "Box", "Option", "Result", "VecDeque", "HashMap", "HashSet",
    "BTreeMap", "BTreeSet", "Rc", "Arc", "IntoIter", "Iter", "IterMut", "Range",
    "RangeInclusive", "Global",
];

/// True when every identifier in the printed type is listed. A generic
/// parameter, local type, closure or `dyn` object fails the test.
fn type_words_within(ty: &str, lists: &[&[&str]]) -> bool {
    let bytes = ty.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < bytes.len() {
        if !is_word(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_word(bytes[i]) {
            i += 1;
        }
        let lifetime = start > 0 && bytes[start - 1] == b'\'';
        let word = &ty[start..i];
        if !lifetime
            && !bytes[start].is_ascii_digit()
            && !lists.iter().any(|list| list.contains(&word))
        {
            return false;
        }
    }
    true
}

fn is_primitive_type(ty: &str) -> bool {
    type_words_within(ty, &[PRIMITIVE_TYPE_WORDS])
}

/// Std containers whose `Index` implementations fail only on a bad index.
fn is_std_indexable(self_ty: &str) -> bool {
    const HEADS: &[&str] = &["[", "str", "String", "Vec<", "std::vec::Vec<", "VecDeque<"];
    let keyed = self_ty.starts_with("HashMap<") || self_ty.starts_with("BTreeMap<");
    HEADS.iter().any(|head| self_ty.starts_with(head))
        || (keyed && type_words_within(self_ty, &[PRIMITIVE_TYPE_WORDS, STD_TYPE_WORDS]))
}

/// Calls into `std` that cannot panic. The list is deliberately short: any call
/// not on it leaves the census incomplete.
fn is_panic_free_std_call(path: &str, callee: &str) -> bool {
    if let Some((self_ty, trait_path, method)) = split_qualified_call(path) {
        let trait_name = strip_generic_args(trait_path);
        let trait_name = trait_name.rsplit("::").next().unwrap_or("");
        let trait_args = trait_path.find('<').map_or("", |at| &trait_path[at..]);
        return match (trait_name, method) {
            ("Iterator", "next") | ("IntoIterator", "into_iter") => [
                "Range<",
                "RangeInclusive<",
                "std::ops::Range<",
                "std::ops::RangeInclusive<",
                "std::slice::Iter<",
                "std::slice::IterMut<",
                "std::vec::IntoIter<",
                "std::array::IntoIter<",
                "Vec<",
                "&Vec<",
                "&mut Vec<",
                "[",
                "&[",
                "&mut [",
            ]
            .iter()
            .any(|head| self_ty.starts_with(head)),
            ("Deref", "deref") | ("DerefMut", "deref_mut") => ["Vec<", "String", "Box<"]
                .iter()
                .any(|head| self_ty.starts_with(head)),
            ("Ord", "cmp" | "min" | "max")
            | ("PartialOrd", "partial_cmp" | "lt" | "le" | "gt" | "ge")
            | ("PartialEq", "eq" | "ne")
            | ("From", "from")
            | ("Into", "into") => is_primitive_type(self_ty) && is_primitive_type(trait_args),
            _ => false,
        };
    }
    let (module, name) = callee.rsplit_once("::").unwrap_or(("", callee));
    match module {
        "core::num" => {
            let total_arithmetic = ["wrapping_", "saturating_", "overflowing_"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                && !name.contains("div")
                && !name.contains("rem");
            name.starts_with("checked_")
                || total_arithmetic
                || matches!(
                    name,
                    "count_ones"
                        | "count_zeros"
                        | "leading_zeros"
                        | "trailing_zeros"
                        | "rotate_left"
                        | "rotate_right"
                        | "swap_bytes"
                        | "to_le_bytes"
                        | "to_be_bytes"
                        | "from_le_bytes"
                        | "from_be_bytes"
                        | "is_power_of_two"
                        | "unsigned_abs"
                        | "abs_diff"
                )
        }
        "core::slice" => matches!(
            name,
            "len"
                | "is_empty"
                | "get"
                | "get_mut"
                | "first"
                | "first_mut"
                | "last"
                | "last_mut"
                | "iter"
                | "iter_mut"
                | "split_first"
                | "split_last"
        ),
        "core::str" => matches!(name, "len" | "is_empty" | "as_bytes"),
        "Vec" => matches!(
            name,
            "new" | "len" | "is_empty" | "pop" | "capacity" | "as_slice" | "as_mut_slice"
        ),
        "String" => matches!(name, "new" | "len" | "is_empty" | "as_str" | "as_bytes"),
        "Option" => matches!(
            name,
            "is_some" | "is_none" | "as_ref" | "as_mut" | "take" | "copied" | "unwrap_or" | "ok_or"
        ),
        "Result" => matches!(
            name,
            "is_ok" | "is_err" | "ok" | "err" | "as_ref" | "as_mut" | "unwrap_or"
        ),
        "Box" => name == "new",
        "std::cmp" => {
            matches!(name, "min" | "max")
                && path.find('<').is_some_and(|at| is_primitive_type(&path[at..]))
        }
        "std::mem" => matches!(name, "swap" | "replace"),
        "std::hint" => name == "black_box",
        // Building a format message runs no `Display` implementation.
        "Arguments" => matches!(name, "new" | "new_const" | "from_str"),
        "core::fmt::rt::Argument" => name.starts_with("new_"),
        _ => false,
    }
}

/// The printed type of a MIR place, from its projection annotation or the
/// declaration of the local.
fn mir_place_type<'a>(body: &'a MirBody<'_>, place: &'a str) -> Option<&'a str> {
    if let Some((_, ty)) = place.rsplit_once(": ") {
        return Some(ty.trim_end_matches(')'));
    }
    let declared = format!("{place}: ");
    for (_, line) in &body.lines {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("let ") else {
            continue;
        };
        let rest = rest.strip_prefix("mut ").unwrap_or(rest);
        if let Some(ty) = rest.strip_prefix(&declared) {
            return Some(ty.trim_end_matches(';'));
        }
    }
    // An argument: read its type up to the next top-level `,` or `)`.
    let at = body
        .header
        .find(&format!("({declared}"))
        .or_else(|| body.header.find(&format!(" {declared}")))?;
    let ty = &body.header[at + 1 + declared.len()..];
    let bytes = ty.as_bytes();
    let mut depth = 0usize;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'<' | b'(' | b'[' | b'{' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b',' | b')' if depth == 0 => return Some(&ty[..i]),
            b'>' | b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Classify a MIR terminator structurally by callee identity (excluding
/// generic type arguments and string literals) before inspecting compiler
/// assertion messages. Returns the callee or drop when the counts added here do
/// not cover every way the terminator can panic.
fn classify_mir_terminator_check(
    body: &MirBody<'_>,
    stripped_trimmed: &str,
    orig_trimmed: &str,
    counts: &mut CheckKindCounts,
) -> Option<String> {
    if stripped_trimmed.starts_with("assert(") {
        let lower = orig_trimmed.to_ascii_lowercase();
        if lower.contains("divide by zero")
            || lower.contains("divisor of zero")
            || lower.contains("remainder of zero")
            || (lower.contains("by zero")
                && (lower.contains("divide") || lower.contains("remainder")))
        {
            counts.div_by_zero = counts.div_by_zero.saturating_add(1);
        } else if lower.contains("overflow")
            || lower.contains("shift left")
            || lower.contains("shift right")
        {
            counts.overflow = counts.overflow.saturating_add(1);
        } else if lower.contains("index out of bounds") || lower.contains("bounds_check") {
            counts.bounds = counts.bounds.saturating_add(1);
        } else {
            counts.explicit_panic = counts.explicit_panic.saturating_add(1);
        }
        return None;
    }

    if !is_mir_call(stripped_trimmed) {
        return None;
    }
    if let Some(rest) = stripped_trimmed.strip_prefix("drop(") {
        let place = rest.split(") -> ").next().unwrap_or(rest);
        let ty = mir_place_type(body, place).unwrap_or(place);
        let std_only = type_words_within(ty, &[PRIMITIVE_TYPE_WORDS, STD_TYPE_WORDS]);
        return (!std_only).then(|| format!("drop of {ty}"));
    }
    let path = mir_callee_path(stripped_trimmed);
    let callee = strip_generic_args(path);
    let unanalyzed = || Some(path.to_string());
    let from_std = callee.starts_with("core::")
        || callee.starts_with("std::")
        || !callee.contains("::");

    if let Some((self_ty, trait_path, method)) = split_qualified_call(path) {
        let trait_name = strip_generic_args(trait_path);
        let trait_name = trait_name.rsplit("::").next().unwrap_or("");
        if matches!(
            (trait_name, method),
            ("Index", "index") | ("IndexMut", "index_mut")
        ) {
            counts.bounds = counts.bounds.saturating_add(1);
            return (!is_std_indexable(self_ty)).then(|| path.to_string());
        }
    }

    if callee.ends_with("::unwrap")
        || callee.ends_with("::unwrap_err")
        || callee.ends_with("::expect")
        || callee.ends_with("::expect_err")
    {
        counts.unwrap_or_expect = counts.unwrap_or_expect.saturating_add(1);
        let owner = callee.rsplit("::").nth(1);
        if !matches!(owner, Some("Option" | "Result")) {
            return unanalyzed();
        }
    } else if callee.ends_with("::unwrap_failed") || callee.ends_with("::expect_failed") {
        counts.unwrap_or_expect = counts.unwrap_or_expect.saturating_add(1);
    } else if callee == "panic_any"
        || callee.ends_with("::panic_any")
        || callee.ends_with("::panic")
        || callee.ends_with("::panic_fmt")
        || callee.ends_with("::panic_display")
        || callee.ends_with("::panic_explicit")
        || callee.ends_with("::panic_nounwind")
        || callee.ends_with("::panic_cannot_unwind")
        || callee.ends_with("::begin_panic")
        || callee.ends_with("::begin_panic_fmt")
        || callee.ends_with("::assert_failed")
    {
        counts.explicit_panic = counts.explicit_panic.saturating_add(1);
        if !from_std {
            return unanalyzed();
        }
    } else if callee.ends_with("::panic_bounds_check") || calls_bounds_failure(&callee) {
        counts.bounds = counts.bounds.saturating_add(1);
    } else if callee.ends_with("::panic_const_div_by_zero")
        || callee.ends_with("::panic_const_rem_by_zero")
    {
        counts.div_by_zero = counts.div_by_zero.saturating_add(1);
    } else if callee.starts_with("core::panicking::")
        || callee.starts_with("std::panicking::")
        || callee.contains("::panicking::")
    {
        let lower = callee.to_ascii_lowercase();
        if lower.contains("div_by_zero") || lower.contains("rem_by_zero") {
            counts.div_by_zero = counts.div_by_zero.saturating_add(1);
        } else if lower.contains("overflow") {
            counts.overflow = counts.overflow.saturating_add(1);
        } else if lower.contains("bounds") || lower.contains("index") {
            counts.bounds = counts.bounds.saturating_add(1);
        } else {
            counts.explicit_panic = counts.explicit_panic.saturating_add(1);
        }
    } else if !is_panic_free_std_call(path, &callee) {
        return unanalyzed();
    }
    None
}

/// One `fn` body of an emitted `.mir` file.
struct MirBody<'a> {
    /// Header text between `fn ` and the argument list.
    name: String,
    header: String,
    /// Original and string-stripped text of each line after the header.
    lines: Vec<(&'a str, String)>,
    closed: bool,
}

impl MirBody<'_> {
    fn base_name(&self) -> &str {
        self.name.split('<').next().unwrap_or(&self.name).trim()
    }
}

fn split_mir_bodies(mir_text: &str) -> Vec<MirBody<'_>> {
    let mut bodies: Vec<MirBody<'_>> = Vec::new();
    let mut brace_depth: i32 = 0;
    for line in mir_text.lines() {
        let stripped = strip_mir_strings_and_comments(line);
        if brace_depth > 0 {
            brace_depth += count_braces(&stripped);
            if let Some(body) = bodies.last_mut() {
                body.lines.push((line, stripped));
                body.closed = brace_depth <= 0;
            }
        } else if let Some(rest) = stripped.trim_start().strip_prefix("fn ") {
            let name = rest.split('(').next().unwrap_or("").trim().to_string();
            brace_depth = count_braces(&stripped);
            bodies.push(MirBody {
                name,
                header: stripped,
                lines: Vec::new(),
                closed: false,
            });
        }
    }
    bodies
}

/// Panic sites of the bodies matching one target and of every local free
/// function they reach.
#[derive(Default)]
struct MirCensus {
    counts: CheckKindCounts,
    matched_bodies: Vec<String>,
    all_closed: bool,
    /// Calls and drops whose panic sites are not in `counts`.
    unanalyzed: BTreeSet<String>,
}

impl MirCensus {
    fn unique_name(&self) -> Option<&str> {
        match self.matched_bodies.as_slice() {
            [name] => Some(name),
            _ => None,
        }
    }
}

fn scan_mir_bodies(mir_text: &str, target_rel_path: &str, exact_qualified: bool) -> MirCensus {
    let bodies = split_mir_bodies(mir_text);
    let suffix = format!("::{target_rel_path}");
    let mut census = MirCensus {
        all_closed: true,
        ..Default::default()
    };
    let mut queue = VecDeque::new();
    // Free functions are the callees that the call text names unambiguously;
    // method headers carry only a source span, so method calls stay unwalked.
    let mut local_fns: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, body) in bodies.iter().enumerate() {
        let base = body.base_name();
        if !base.is_empty() && !base.contains('{') {
            local_fns.insert(base, idx);
        }
        let hit = base == target_rel_path || (!exact_qualified && base.ends_with(&suffix));
        if hit {
            census.matched_bodies.push(body.name.clone());
            queue.push_back(idx);
        }
    }

    let mut visited = BTreeSet::new();
    while let Some(idx) = queue.pop_front() {
        if !visited.insert(idx) {
            continue;
        }
        let body = &bodies[idx];
        census.all_closed &= body.closed;
        for (orig, stripped) in &body.lines {
            let stripped_trimmed = stripped.trim_start();
            let callee = strip_generic_args(mir_callee_path(stripped_trimmed));
            if is_mir_call(stripped_trimmed) && stripped_trimmed.contains(" = ") {
                if let Some(&local) = local_fns.get(callee.as_str()) {
                    queue.push_back(local);
                    continue;
                }
            }
            if let Some(what) = classify_mir_terminator_check(
                body,
                stripped_trimmed,
                orig.trim_start(),
                &mut census.counts,
            ) {
                census.unanalyzed.insert(what);
            }
        }
    }
    census
}

fn parse_mir_checks(
    mir_text: &str,
    target_rel_path: &str,
    exact_qualified: bool,
    llbc_confirmed_target: bool,
) -> MirCensus {
    let mut census = scan_mir_bodies(mir_text, target_rel_path, exact_qualified);
    // `rustc --emit=mir` uses `trimmed_def_paths`, dropping module prefixes on
    // free-function headers whose short name is unique in the crate. Only fall
    // back to that trimmed short name when Charon LLBC already confirmed the
    // canonical qualified target and no qualified free function shares the suffix.
    if census.matched_bodies.is_empty()
        && exact_qualified
        && llbc_confirmed_target
        && target_rel_path.contains("::")
        && !target_rel_path.contains('<')
    {
        let short_fn = target_rel_path.rsplit("::").next().unwrap_or("");
        let qual_suffix = format!("::{short_fn}");
        let has_qualified_free_fn = mir_text.lines().any(|line| {
            let stripped = strip_mir_strings_and_comments(line);
            let Some(rest) = stripped.trim_start().strip_prefix("fn ") else {
                return false;
            };
            let fn_name = rest.split('(').next().unwrap_or("").trim();
            let base_name = fn_name.split('<').next().unwrap_or(fn_name).trim();
            !base_name.contains('<')
                && !fn_name.starts_with("<impl ")
                && !fn_name.contains("::<impl ")
                && base_name.ends_with(&qual_suffix)
        });
        if !short_fn.is_empty() && !has_qualified_free_fn {
            census = scan_mir_bodies(mir_text, short_fn, true);
        }
    }
    census
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b':'
}

/// Call and drop terminators. A diverging call whose only successor is a
/// cleanup block prints as `-> bbN`.
fn is_mir_call(stripped_trimmed: &str) -> bool {
    !stripped_trimmed.starts_with("switchInt(")
        && [") -> [", ") -> bb", ") -> !", ") -> unwind"]
            .iter()
            .any(|end| stripped_trimmed.contains(end))
}

fn line_calls_mir_symbol(stripped_trimmed: &str, target_fn_name: &str) -> bool {
    if !is_mir_call(stripped_trimmed) {
        return false;
    }
    let mut search = 0usize;
    while let Some(rel) = stripped_trimmed[search..].find(target_fn_name) {
        let start = search + rel;
        let end = start + target_fn_name.len();
        let left_ok = start == 0 || !is_ident_char(stripped_trimmed.as_bytes()[start - 1]);
        let rest = &stripped_trimmed[end..];
        let right_ok = rest.starts_with('(') || rest.starts_with("::<") || rest.starts_with('<');
        if left_ok && right_ok {
            return true;
        }
        search = start + 1;
    }
    false
}

/// Direct callers of one function found in the target's MIR.
struct MirCallers {
    direct: u32,
    /// The function is also used as a value, so it has callers that `direct`
    /// does not include.
    taken_as_value: bool,
}

/// Whether `target_fn_name` appears as a function item rather than as a callee:
/// `{name}` in a type or constant, `name as fn(..)`, or a static's `fn: name`.
fn mir_takes_as_value(mir_text: &str, target_fn_name: &str) -> bool {
    mir_text.lines().any(|line| {
        let stripped = strip_mir_strings_and_comments(line);
        stripped
            .match_indices(target_fn_name)
            .filter(|(at, _)| *at == 0 || !is_ident_char(stripped.as_bytes()[at - 1]))
            .any(|(at, name)| {
                let rest = &stripped[at + name.len()..];
                rest.starts_with('}')
                    || rest.starts_with(" as ")
                    || (rest.starts_with("::<") && (rest.contains(">}") || rest.contains("> as ")))
                    || stripped[..at].ends_with("(fn: ")
            })
    })
}

/// Count distinct non-self MIR `fn` bodies inside the same target `.mir` file
/// that call `target_fn_name`.
fn count_mir_callers(mir_text: &str, target_fn_name: &str) -> u32 {
    let mut callers = BTreeSet::new();
    let mut cur_fn: Option<String> = None;
    let mut brace_depth: i32 = 0;
    for line in mir_text.lines() {
        let stripped = strip_mir_strings_and_comments(line);
        let trimmed = stripped.trim_start();
        if cur_fn.is_none() {
            if let Some(rest) = trimmed.strip_prefix("fn ") {
                let fn_name = rest.split('(').next().unwrap_or("").trim().to_string();
                brace_depth = count_braces(&stripped);
                if brace_depth > 0 {
                    cur_fn = Some(fn_name);
                }
            }
            continue;
        }
        brace_depth += count_braces(&stripped);
        if let Some(ref caller) = cur_fn {
            if caller != target_fn_name && line_calls_mir_symbol(trimmed, target_fn_name) {
                callers.insert(caller.clone());
            }
        }
        if brace_depth <= 0 {
            cur_fn = None;
            brace_depth = 0;
        }
    }
    callers.len() as u32
}

fn count_braces(line: &str) -> i32 {
    let mut d = 0i32;
    for ch in line.chars() {
        match ch {
            '{' => d += 1,
            '}' => d -= 1,
            _ => {}
        }
    }
    d
}

fn mangled_segment_chain(crate_ident: &str, target_rel_path: &str) -> String {
    let base = target_rel_path.split('<').next().unwrap_or(target_rel_path);
    let mut out = String::new();
    if !crate_ident.is_empty() {
        out.push_str(&format!("{}{crate_ident}", crate_ident.len()));
    }
    for seg in base.split("::").filter(|s| !s.is_empty()) {
        out.push_str(&format!("{}{seg}", seg.len()));
    }
    out
}

fn llvm_define_matches_symbol(header: &str, crate_ident: &str, target_rel_path: &str) -> bool {
    let base = target_rel_path.split('<').next().unwrap_or(target_rel_path);
    if !base.contains("::") {
        let plain_pat = format!("@{base}(");
        if header.contains(&plain_pat) {
            return true;
        }
    }
    let chain = mangled_segment_chain(crate_ident, base);
    if chain.is_empty() {
        return false;
    }
    let mut search = 0usize;
    while let Some(rel) = header[search..].find(&chain) {
        let pos = search + rel;
        let end = pos + chain.len();
        let prev_is_digit = pos > 0 && header.as_bytes()[pos - 1].is_ascii_digit();
        let rest = &header[end..];
        let end_ok = rest.starts_with('(')
            || rest.starts_with('E')
            || rest.starts_with("17h");
        if !prev_is_digit && end_ok {
            return true;
        }
        search = pos + 1;
    }
    false
}

fn parse_llvm_checks(
    ll_text: &str,
    crate_ident: &str,
    target_rel_path: &str,
) -> (CheckKindCounts, u32, LlvmSymbolState) {
    let mut counts = CheckKindCounts::default();
    let mut unattributed_caller_panics = 0u32;
    let mut matched_defines = 0usize;
    let mut in_target = false;
    let mut in_other = false;

    for line in ll_text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("define ") {
            if llvm_define_matches_symbol(trimmed, crate_ident, target_rel_path) {
                in_target = true;
                in_other = false;
                matched_defines += 1;
            } else {
                in_target = false;
                in_other = true;
            }
            continue;
        }
        if (in_target || in_other) && trimmed == "}" {
            in_target = false;
            in_other = false;
            continue;
        }
        let is_panic_call = (trimmed.starts_with("call ")
            || trimmed.starts_with("tail call ")
            || trimmed.starts_with("invoke "))
            && (trimmed.contains("panic")
                || trimmed.contains("unwrap_failed")
                || trimmed.contains("expect_failed")
                || calls_bounds_failure(trimmed));
        if is_panic_call {
            if in_target {
                bump_kind_for_text(&mut counts, trimmed);
            } else if in_other {
                unattributed_caller_panics = unattributed_caller_panics.saturating_add(1);
            }
        }
    }

    let short_sym = target_rel_path
        .split('<')
        .next()
        .unwrap_or(target_rel_path)
        .rsplit("::")
        .next()
        .unwrap_or(target_rel_path);
    if matched_defines > 1 {
        (
            CheckKindCounts::default(),
            unattributed_caller_panics,
            LlvmSymbolState::Ambiguous,
        )
    } else if matched_defines == 1 {
        (counts, unattributed_caller_panics, LlvmSymbolState::Emitted)
    } else if ll_text.contains(short_sym) {
        (
            CheckKindCounts::default(),
            unattributed_caller_panics,
            LlvmSymbolState::InlinedOnly,
        )
    } else {
        (
            CheckKindCounts::default(),
            unattributed_caller_panics,
            LlvmSymbolState::NotFound,
        )
    }
}

/// Discover Kani 0.68.0 harnesses for a contained package directory using
/// `cargo kani list --format pretty` with a scratch `CARGO_TARGET_DIR` (zero
/// files written into the repository). Returns `Err` on missing Kani or CLI
/// failure instead of collapsing errors into `[]`.
pub fn discover_kani_harnesses_checked(
    canon_root: &Path,
    cfg: &ProveRsConfig,
    pkg_dir: &Path,
    base_envs: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<Vec<String>> {
    let kani_bin = resolve_user_tool("cargo-kani");
    if !kani_bin.is_file() {
        return Err(VerifyError::Toolchain(
            "cargo-kani is not installed".into(),
        ));
    }
    let scratch = tempfile::Builder::new()
        .prefix("braind-kani-list-")
        .tempdir()?;
    let target_dir = scratch.path().join("target");
    let target_str = target_dir.display().to_string();
    let scratch_str = scratch.path().display().to_string();
    let mut envs: Vec<(&str, &str)> = base_envs
        .iter()
        .copied()
        .filter(|(k, _)| *k != "CARGO_TARGET_DIR" && *k != "TMPDIR")
        .collect();
    envs.push(("CARGO_TARGET_DIR", &target_str));
    envs.push(("TMPDIR", &scratch_str));

    let args = vec![
        "kani".to_string(),
        "list".to_string(),
        "--format".to_string(),
        "pretty".to_string(),
    ];
    let out = execute_trusted_repo_tool(
        canon_root,
        cfg,
        &resolve_user_tool("cargo"),
        &args,
        pkg_dir,
        &envs,
        timeout_secs,
        MAX_TOOL_OUTPUT_BYTES,
        "cargo kani list",
    )?;
    if !out.success {
        return Err(VerifyError::CommandFailed {
            step: "cargo kani list".into(),
            detail: first_non_empty_line(&out.stderr, &out.stdout),
        });
    }
    parse_kani_list_pretty(&out.stdout)
}

fn parse_kani_list_pretty(stdout: &str) -> Result<Vec<String>> {
    let Some(idx) = stdout.find("Standard Harnesses") else {
        return Err(VerifyError::CommandFailed {
            step: "cargo kani list".into(),
            detail: "output omitted 'Standard Harnesses' section".into(),
        });
    };
    let mut harnesses = Vec::new();
    for line in stdout[idx..].lines().skip(1) {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            if !harnesses.is_empty() && trimmed.is_empty() {
                break;
            }
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        // Expect `| <tag> | <crate> | <harness> |` -> cols = ["", tag, crate, harness, ""]
        if cols.len() >= 5 {
            if cols[1].eq_ignore_ascii_case("Total") {
                break;
            }
            if cols[2].eq_ignore_ascii_case("Crate") && cols[3].eq_ignore_ascii_case("Harness") {
                continue;
            }
            if !cols[3].is_empty() {
                harnesses.push(cols[3].to_string());
            }
        }
    }
    Ok(harnesses)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_helpers_never_overflow_u32() {
        let max = CheckKindCounts {
            div_by_zero: u32::MAX,
            overflow: 1,
            ..Default::default()
        };
        assert!(has_any_check(&max));
        assert_eq!(check_count_u64(&max), (u32::MAX as u64) + 1);
        assert!(!has_any_check(&CheckKindCounts::default()));
    }

    #[test]
    fn mir_and_llvm_parsers_attribute_target_checks_separately_from_caller_panics() {
        let mir = r#"
fn countdown(_1: u32) -> u32 {
    bb0: {
        _2 = SubWithOverflow(copy _1, const 1_u32);
        assert(!move (_2.1: bool), "attempt to compute `{} - {}`, which would overflow", copy _1, const 1_u32) -> [success: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
        let exact = parse_mir_checks(mir, "countdown", true, true);
        assert_eq!(exact.matched_bodies.len(), 1);
        assert!(exact.all_closed);
        assert_eq!(exact.counts.overflow, 1);

        // Trimmed rustc MIR headers match qualified targets only when LLBC confirmed the target.
        let trimmed = parse_mir_checks(mir, "sub::countdown", true, true);
        assert_eq!(trimmed.matched_bodies.len(), 1);
        assert!(trimmed.all_closed);
        assert_eq!(trimmed.unique_name(), Some("countdown"));
        assert_eq!(trimmed.counts.overflow, 1);
        let unconfirmed = parse_mir_checks(mir, "other::countdown", true, false);
        assert!(unconfirmed.matched_bodies.is_empty());
        assert!(unconfirmed.unique_name().is_none());

        // Quoted braces and call-like string literals MUST NOT close scopes or fabricate callers.
        let quoted_mir = r#"
fn probe(_1: Option<u32>) -> u32 {
    scope 1 {
        debug _s => const "}";
    }
    bb0: {
        _0 = Option::<u32>::unwrap(copy _1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
fn fake_caller() -> &str {
    bb0: {
        _0 = const "probe(";
        return;
    }
}
fn real_caller(_1: Option<u32>) -> u32 {
    bb0: {
        _0 = probe(copy _1) -> [return: bb1, unwind continue];
    }
    bb1: {
        return;
    }
}
"#;
        let quoted = parse_mir_checks(quoted_mir, "probe", true, true);
        assert_eq!(quoted.matched_bodies.len(), 1);
        assert!(quoted.all_closed);
        assert_eq!(quoted.unique_name(), Some("probe"));
        assert_eq!(quoted.counts.unwrap_or_expect, 1);
        assert_eq!(count_mir_callers(quoted_mir, "probe"), 1);

        // Unclosed MIR body MUST report all_closed = false.
        let unclosed_mir = "fn trunc(_1: u32) -> u32 {\n    bb0: {\n        return;\n";
        let unclosed = parse_mir_checks(unclosed_mir, "trunc", true, true);
        assert_eq!(unclosed.matched_bodies.len(), 1);
        assert!(!unclosed.all_closed);

        let ll = r#"
define i32 @_RNvCsabc_4demo9countdown(i32 %x) {
start:
  ret i32 0
}
define void @_RNvCsabc_4demo15unrelated_panic() {
start:
  call void @_RNvNtNtCscore9panicking11panic_const24panic_const_div_by_zero()
  ret void
}
"#;
        let (surv, unattr, state) = parse_llvm_checks(ll, "demo", "countdown");
        assert_eq!(state, LlvmSymbolState::Emitted);
        assert!(!has_any_check(&surv));
        assert_eq!(unattr, 1);
    }

    #[test]
    fn llvm_parser_handles_inlined_only_without_claiming_elision() {
        let ll = r#"
; avg_prefix was inlined into caller
define i32 @_RNvCsabc_4demo6caller(i32 %x) {
start:
  call void @_RNvNtNtCscore9panicking11panic_const24panic_const_div_by_zero()
  ret i32 0
}
"#;
        let (surv, unattr, state) = parse_llvm_checks(ll, "demo", "avg_prefix");
        assert_eq!(state, LlvmSymbolState::InlinedOnly);
        assert!(!has_any_check(&surv));
        assert_eq!(unattr, 1);
    }

    #[test]
    fn call_shapes_that_are_not_direct_are_unresolved() {
        for func in [
            serde_json::json!({"Regular": {"kind": {"Trait": [{}, 0]}}}),
            serde_json::json!({"Regular": {"kind": {"Fun": {"Unlisted": 1}}}}),
            serde_json::json!({"Unlisted": 1}),
            serde_json::json!("Unlisted"),
        ] {
            let body = serde_json::json!({"Call": {"call": {"func": func}}});
            let (mut callees, mut unresolved) = (BTreeSet::new(), false);
            walk_body_value(
                &body,
                &mut callees,
                &mut false,
                &mut false,
                &mut false,
                &mut unresolved,
            );
            assert!(unresolved, "{func}");
            assert!(callees.is_empty(), "{func}");
        }
    }


    #[test]
    fn surviving_core_failure_entry_points_are_bounds_sites() {
        let ll = r#"
define void @_RNvCsabc_4demo3mid(i64 %a, i64 %b, i64 %n) {
start:
  call void @_RNvNtNtCsabc_4core5slice5index16slice_index_fail(i64 %a, i64 %b, i64 %n)
  call void @_RNvNvNtCsabc_4core5slice20copy_from_slice_impl17len_mismatch_fail(i64 %a, i64 %b)
  tail call void @_ZN4core3str16slice_error_fail17h0123456789abcdefE(i64 %a, i64 %b)
  unreachable
}
"#;
        let (surviving, _, state) = parse_llvm_checks(ll, "demo", "mid");
        assert_eq!(state, LlvmSymbolState::Emitted);
        assert_eq!(surviving.bounds, 3, "{surviving:?}");
    }

}
