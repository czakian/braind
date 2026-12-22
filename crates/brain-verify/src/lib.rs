//! `brain-verify` — standalone, project-agnostic verification triage, manifest
//! replay, proof auditing, negative-control mutation testing, and receipt
//! freshness engine.

pub mod engine;
pub mod error;
pub mod freshness_kernel;
pub mod manifest;
pub mod triage;
pub mod triage_kernel;

pub use engine::{
    check_llbc, check_receipt_freshness_on_disk, lean_path, replay_manifest, toolchain_status,
    ClaimRecord, ComparatorReport, FreshnessReport, ReplayOptions, ToolProbe, ToolchainReceipt,
    ToolchainStatus, VerificationReceipt, DEFAULT_AENEAS_PIN, PROOF_INDEX_LEAN,
};
pub use error::{Result, VerifyError};
pub use freshness_kernel::check_receipt_freshness;
pub use manifest::{
    resolve_contained_file, resolve_contained_manifest, validate_comparator_config_bytes,
    validate_rel_path, AuditSpec, ComparatorSpec, LeanModuleSpec, NegativeMutationSpec,
    RustExtractSpec, VerifyManifest, MANIFEST_SCHEMA, PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};
pub use triage::{
    build_triage_request, triage, triage_many, verify_rubric_v1_questions, MultiTriageReceipt,
    SubjectKind, TriageActionWire, TriagePairConsensusWire, TriageReceipt, TriageScores,
    VerificationBundle, DEFAULT_MIN_CONFIDENCE, DEFAULT_MIN_FORMAL_ROI, Q_BLAST_RADIUS,
    Q_CORE_ISOLABILITY, Q_FORMAL_ROI, Q_MISSING_EVIDENCE, Q_ROUTE, Q_SPEC_CLARITY,
    ROUTE_AENEAS_LEAN4, ROUTE_AENEAS_PLUS_LEAN4, ROUTE_BOUNDED_KANI, ROUTE_PURE_LEAN4,
    ROUTE_TESTS_ONLY, TRIAGE_COMPARE_SCHEMA, TRIAGE_RECEIPT_SCHEMA, VERIFY_RUBRIC_V1,
};
pub use triage_kernel::{adjudicate_triage_pair, classify_triage, TriageAction, TriagePairConsensus};
