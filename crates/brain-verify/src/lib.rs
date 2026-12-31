//! `brain-verify` — standalone, project-agnostic verification triage, manifest
//! replay, proof auditing, negative-control mutation testing, and receipt
//! freshness engine.

pub mod baseline;
mod classify_kernel;
pub mod engine;
pub mod eq_kernel;
pub mod error;
pub mod exec_boundary;
pub mod fold_kernel;
pub mod freshness_kernel;
pub mod integrity_kernel;
pub mod manifest;
pub mod prove_rs_config;
pub mod rust_ir;
pub mod triage;
pub mod triage_kernel;

pub use baseline::{
    check_manifest_baseline, diff_baseline, freeze_manifest_baseline, freeze_modules,
    freeze_module_source, load_baseline_file, split_decls, BaselineReport, DeclRef, ModuleBaseline,
    SpecBaseline, SPEC_BASELINE_SCHEMA,
};
pub use engine::{
    check_kernel_integrity, check_llbc, check_receipt_freshness_on_disk, lean_path,
    receipt_with_proof_evidence, replay_manifest, replay_manifest_with_workers, toolchain_status,
    ClaimRecord, CmdOutcome,
    ComparatorReport, FreshnessReport, LocalReplay, ModuleTiming, ReplayOptions, ReplayProfile,
    ReplayWorkers, ToolProbe, ToolchainReceipt, ToolchainStatus, VerificationReceipt,
    VerifiedObligation, DEFAULT_AENEAS_PIN, PROOF_INDEX_LEAN,
};
pub use error::{Result, VerifyError};
pub use exec_boundary::{
    build_sanitized_env, execute_trusted_repo_tool, read_bounded_file, resolve_user_tool,
    validate_package_name, validate_rust_symbol, validate_trusted_repo_root, MAX_ARTIFACT_BYTES,
    MAX_SOURCE_INPUT_BYTES, MAX_TOOL_OUTPUT_BYTES,
};
pub use eq_kernel::bytes_equal;
pub use fold_kernel::count_true;
pub use freshness_kernel::check_receipt_freshness;
pub use integrity_kernel::contains_token;
pub use manifest::{
    resolve_contained_file, resolve_contained_manifest, validate_comparator_config_bytes,
    validate_rel_path, AuditSpec, ComparatorSpec, LeanModuleSpec, LeanPartition, NegativeMutationSpec,
    ObligationKind, ObligationSpec, RustExtractSpec, VerifyManifest, MANIFEST_SCHEMA,
    PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};
pub use prove_rs_config::{
    ProveRsConfig, DEFAULT_IR_TIMEOUT_SECS, DEFAULT_MEMORY_MIB, DEFAULT_REPLAY_TIMEOUT_SECS,
    PROVE_RS_CONFIG_FILE,
};
pub use rust_ir::{
    check_count_u64, compute_llbc_target_provenance, discover_kani_harnesses_checked,
    has_any_check, inspect_rust_ir, resolve_contained_cargo_package, CheckEvidence,
    CheckKindCounts, CheckSiteProvenance, ClippyHazard, CompileConfig, CoverageState,
    IncompleteReason, LlvmSymbolState, LoopFacts, Obs, OpaqueKind, ReachableOpaque,
    ResolvedCargoTarget, RustIrOptions, RustIrReport, TargetImplProvenance, TargetSelection,
    MAX_PRETTY_LLBC_BYTES,
};
pub use triage::{
    build_rubric_v2_request, classify_contract_status, compute_spec_sha256,
    derive_verified_precond_coverage, triage_v2, validate_spec, AgentBooleanSpec, ContractStatus,
    DomainSpec, ObligationItem, ObligationOrigin, PanicKind, PanicPolicy, PayoffKind,
    PrecondCoverage, ProofGoalSpec, QuestionAssessment, ScoreOutWire, TargetGuarantees,
    TriageBundleV2, TriageInputV2, TriageReceiptV2, TriageScoresV2, WrapperSpec, DEFAULT_MAX_SPREAD_BPS,
    MAX_AGENT_QUESTIONS, Q_HAS_EXECUTABLE_ORACLE, Q_HAS_METAMORPHIC_LAW, Q_HIGH_BLAST_RADIUS,
    Q_MODEL_PRESERVES_SEMANTICS, Q_NEEDS_PURE_CORE_REFACTOR, Q_PAYOFF_CHECK_ELISION,
    Q_PAYOFF_FAST_PATH_ALGO, Q_PAYOFF_HALTING_CRITICAL, Q_PAYOFF_RETRY_OR_BUDGET,
    Q_PAYOFF_UPSTREAM_INVARIANT, Q_POSTCOND_REJECTS_TRIVIAL, Q_SPEC_COVERS_DOC_PANICS,
    Q_SPEC_COVERS_DOC_SAFETY, Q_SPEC_COVERS_SURVIVING_CHECKS, Q_SPEC_NON_VACUOUS_INTENT,
    TRIAGE_COMPARE_SCHEMA_V2, TRIAGE_RECEIPT_SCHEMA_V2, UNCERTAIN_HIGH_BPS, UNCERTAIN_LOW_BPS,
    VERIFY_RUBRIC_V2,
};
pub use triage_kernel::{
    eval_triage_v2, fan_in_factor_bp, has_any_check_counts, mul_bp, obligation_precedes,
    pool_signal_pair, wavg2, wavg3, Coverage, KernelChecks, ObsLoops, ObsU32, PooledSignal,
    ScoreOut, Signal, TriageKernelInput, TriageKernelOut,
};
