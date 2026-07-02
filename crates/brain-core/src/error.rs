use crate::record::{BrainId, RecordId};

pub type Result<T, E = BrainError> = std::result::Result<T, E>;

/// Error taxonomy for brain-core (§0.4 of docs/PLAN.md).
///
/// Machine-readable variants so MCP tool handlers can map them onto error
/// codes with `reason` fields (§9) and agent retries can be conditional.
#[derive(Debug, thiserror::Error)]
pub enum BrainError {
    #[error("brain not found: {0}")]
    BrainNotFound(BrainId),

    #[error("record not found: {0}")]
    RecordNotFound(RecordId),

    #[error("near-duplicate of existing record {duplicate_of} (cosine {cosine:.3})")]
    Duplicate {
        duplicate_of: RecordId,
        cosine: f32,
    },

    #[error("journal corrupt at seq {seq}: {detail}")]
    JournalCorrupt { seq: u64, detail: String },

    #[error("journal hash chain broken at seq {seq}")]
    HashChainBroken { seq: u64 },

    #[error("invalid record ref {0:?}: expected `brain:record_id`")]
    InvalidRecordRef(String),

    #[error("invalid config: {0}")]
    InvalidConfig(String),

    #[error("invalid taxonomy: {0}")]
    InvalidTaxonomy(String),

    #[error("session not found or expired: {0}")]
    SessionExpired(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("toml parse error: {0}")]
    Toml(#[from] toml::de::Error),
}
