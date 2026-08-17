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
}
