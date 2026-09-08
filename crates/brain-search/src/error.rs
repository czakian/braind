use brain_embed::EmbedError;
use brain_store::StoreError;

pub type Result<T, E = SearchError> = std::result::Result<T, E>;

/// Errors of the think pipeline and the bridges. Store and embed errors
/// pass through typed; `Invalid` is a caller mistake (bad view, a
/// pointer of the wrong shape for the view) and `NotFound` a pointer that
/// resolves to nothing — both map to loud tool refusals.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Embed(#[from] EmbedError),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    NotFound(String),
}

pub(crate) fn invalid(msg: impl Into<String>) -> SearchError {
    SearchError::Invalid(msg.into())
}

pub(crate) fn not_found(msg: impl Into<String>) -> SearchError {
    SearchError::NotFound(msg.into())
}
