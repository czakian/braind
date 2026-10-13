//! brain-search: the think pipeline over attached partitions (DESIGN-v1
//! §8, §9). The vector space FINDS — one dense query per partition with
//! predicates pushed down, one global candidate pool, one late-interaction
//! rerank, one blend — and the SOURCE answers: every result is a typed
//! pointer with a source-specific payload assembled under a token budget.
//!
//! Sits above the encoders (`brain-embed`) and the stores (`brain-store`);
//! the daemon and the eval harness are its only callers.

pub mod bridge;
pub mod bridges;
pub mod envelope;
pub mod error;
pub mod hash;
pub mod think;

pub use bridge::{
    bridge_for, bridges, follow, AttachedViews, Bridge, FollowOpts, Found, Space, ViewRunner,
};
pub use envelope::{Envelope, FocusReport, Follow, Lead, Payload, ThinkResponse};
pub use error::{Result, SearchError};
pub use hash::content_hash;
pub use think::{think, AttachedBrain, ThinkArgs};
