//! brain-core: the spine of braind.
//!
//! Types, kind semantics, journal WAL, and the trait seams everything else
//! implements against. Design authority: docs/DESIGN.md (section references
//! throughout as §N).

pub mod brain;
pub mod chunk;
pub mod config;
pub mod error;
pub mod export;
pub mod file_store;
pub mod journal;
pub mod record;
pub mod store;
pub mod taxonomy;

pub use error::{BrainError, Result};
pub use record::{
    BrainId, Evidence, EvidenceType, Kind, KindSemantics, Link, LinkRel, Origin, Record,
    RecordId, RecordRef, Tier,
};
