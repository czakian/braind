use crate::record::{BrainId, RecordId};

pub type Result<T, E = BrainError> = std::result::Result<T, E>;

/// Error taxonomy for brain-core. Machine-readable variants so tool handlers
/// can map them onto error codes with `reason` fields and agent retries can
/// be conditional.
#[derive(Debug, thiserror::Error)]
pub enum BrainError {
    #[error("brain not found: {0}")]
    BrainNotFound(BrainId),

    #[error("record not found: {0}")]
    RecordNotFound(RecordId),

    #[error("invalid record ref {0:?}: expected `brain:record_id`")]
    InvalidRecordRef(String),

    #[error(
        "invalid brain name {0:?}: expected /-separated segments of [a-z0-9][a-z0-9_-]* (max 64 chars each)"
    )]
    InvalidBrainName(String),

    #[error(
        "invalid pointer {0:?}: expected brain:entity, brain:entity#chunk[-chunk], or brain:collection:key"
    )]
    InvalidPointer(String),
}
