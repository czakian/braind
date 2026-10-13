//! brain-core: the spine of braind.
//!
//! The record model (types, kind semantics, evidence, links) and the chunker
//! that prepares record bodies for embedding. Storage lives outside this
//! crate: knowledge in Lance, operational state in SQLite (v1 design).

pub mod chunk;
pub mod error;
pub mod name;
pub mod pointer;
pub mod record;
pub mod standards;
pub mod view;

pub use error::{BrainError, Result};
pub use name::{BrainName, HostOrigin, NameSpec};
pub use pointer::{ChunkRange, Pointer};
pub use record::{
    BrainId, Evidence, EvidenceType, Kind, KindSemantics, Link, LinkRel, Origin, Record, RecordId,
    RecordRef, Tier,
};
pub use view::ViewQuery;
