//! Error types for `brain-verify`.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("invalid verification bundle: {0}")]
    InvalidBundle(String),
    #[error("decision provider error: {0}")]
    Decision(#[from] brain_decide::DecideError),
    #[error("decision provider wire error: {0}")]
    ProviderWire(String),
    #[error("invalid verification manifest: {0}")]
    InvalidManifest(String),
    #[error("invalid spec baseline: {0}")]
    InvalidBaseline(String),
    #[error("invalid verification receipt: {0}")]
    InvalidReceipt(String),
    #[error("path containment violation: {0}")]
    PathViolation(String),
    #[error("untrusted repository root: {0}")]
    UntrustedRepoRoot(String),
    #[error("toolchain error: {0}")]
    Toolchain(String),
    #[error("invalid Charon LLBC output: {0}")]
    Llbc(String),
    #[error("command failed during {step}: {detail}")]
    CommandFailed { step: String, detail: String },
    #[error("proof audit failed: {0}")]
    AuditFailed(String),
    #[error("negative-control mutant {name:?} survived in {file:?}")]
    NegativeSurvived { name: String, file: String },
    #[error("negative-control mutant {name:?} failed expectation: {detail}")]
    NegativeMismatch { name: String, detail: String },
    #[error("lake comparator failed: {0}")]
    ComparatorFailed(String),
    #[error("kernel-integrity token {token:?} in captured source {path:?}")]
    KernelIntegrityViolation { path: String, token: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T, E = VerifyError> = std::result::Result<T, E>;
