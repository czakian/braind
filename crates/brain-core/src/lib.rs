//! brain-core: the spine of braind.
//!
//! The record model (types, kind semantics, evidence, links) and the chunker
//! that prepares record bodies for embedding. Storage lives outside this
//! crate: knowledge in Lance, operational state in SQLite (v1 design).

pub mod chunk;
pub mod error;
pub mod lifecycle;
pub mod markdown;
pub mod name;
pub mod pointer;
pub mod record;
pub mod standards;
pub mod validity;
pub mod view;

pub use error::{BrainError, Result};
pub use lifecycle::{
    evaluate_forgetting, plan_consolidation, ConsolidationDraft, ConsolidationSource, FadeDecision,
    LifecycleCandidate,
};
pub use markdown::{
    export_markdown, extract_candidates, extract_with, filter_subset, filter_subset_window,
    parse_markdown, plan_import, plan_import_for, validate_import, Candidate, ExtractionConfig,
    ExtractionError, Extractor, HeuristicExtractor, ImportError, ImportPlan, MarkdownError,
    MarkdownRecord,
};
pub use name::{BrainName, HostOrigin, NameSpec};
pub use pointer::{ChunkRange, Pointer};
pub use record::{
    BrainId, Evidence, EvidenceType, Kind, KindSemantics, Link, LinkRel, Origin, Record, RecordId,
    RecordRef, Tier,
};
pub use validity::{chain_tombstoned, derive_validity, version_at, ValidityInterval, VersionEvent};
pub use view::{query_ref, ViewQuery};
