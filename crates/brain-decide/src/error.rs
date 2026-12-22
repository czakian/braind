//! Error types for `brain-decide`.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DecideError {
    #[error("invalid decision request: {0}")]
    InvalidRequest(String),
    #[error("unknown decision provider {0:?}")]
    UnknownProvider(String),
    #[error("missing credentials for provider {provider}: {detail}")]
    MissingCredentials { provider: String, detail: String },
    #[error("provider {provider} does not support modality {modality}")]
    UnsupportedModality { provider: String, modality: String },
    #[error("budget guard refused call: {0}")]
    BudgetExceeded(String),
    #[error("provider {provider} quota or billing error (HTTP {status}): {message}")]
    QuotaOrBilling {
        provider: String,
        status: u16,
        message: String,
    },
    #[error("provider {provider} blocked input: {reason}")]
    Blocked { provider: String, reason: String },
    #[error("provider {provider} refused question {question:?}")]
    ModelRefusal { provider: String, question: String },
    #[error("provider {provider} HTTP/wire error: {detail}")]
    ProviderWire { provider: String, detail: String },
    #[error("configuration error: {0}")]
    Config(String),
}

pub type Result<T, E = DecideError> = std::result::Result<T, E>;
