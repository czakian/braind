//! Bridges (DESIGN-v1 §9): the device-driver seam between the think
//! pipeline and a backing source. The pipeline knows nothing about
//! sources — it asks every bridge to FIND candidates, reranks and blends
//! the pooled candidates uniformly, and hands each surviving candidate
//! back to its bridge to ASSEMBLE an envelope (the source answers). A
//! pointer's source selects the bridge that FOLLOWS it.
//!
//! The set of bridges is closed and lives here; drivers (descriptors in
//! the embedding space) are data. Three duties are shaped for later
//! bridges and unused by the internal ones: `act` (side effects; `follow`
//! is side-effect-free by contract) and credential references live on
//! the driver, not the trait, until an external bridge needs them.

use std::any::Any;

use async_trait::async_trait;
use brain_core::Pointer;
use brain_store::SearchSpec;
use serde_json::Value;

use crate::bridges::{chunk::ChunkBridge, row::RowBridge};
use crate::envelope::Envelope;
use crate::error::Result;
use crate::think::AttachedBrain;

/// One stage-1 candidate, source-agnostic for the pool: what rerank and
/// blend need, plus the bridge's private detail for assembly.
pub struct Found {
    pub pointer: Pointer,
    /// Stage-1 dense distance (lower is closer).
    pub distance: f32,
    /// Stored late-interaction matrix as (f16 bytes, token count) — the
    /// matrix is OPTIONAL per source; `None` reranks neutrally.
    pub matrix: Option<(Vec<u8>, usize)>,
    /// The timestamp recency is computed from.
    pub at: String,
    /// Best-per-group key within the brain (an entity for chunks, the row
    /// for rows): one envelope per group on a page.
    pub group: String,
    /// The bridge's own hit type, downcast in `assemble`.
    pub detail: Box<dyn Any + Send + Sync>,
}

/// Options for `follow` (§8.5): neighbors around a chunk, a section by
/// breadcrumb, and the page budget.
#[derive(Debug, Clone)]
pub struct FollowOpts {
    pub before: usize,
    pub after: usize,
    pub section: Option<String>,
    pub budget_tokens: Option<usize>,
    pub offset: usize,
}

impl Default for FollowOpts {
    fn default() -> Self {
        FollowOpts {
            before: 2,
            after: 2,
            section: None,
            budget_tokens: None,
            offset: 0,
        }
    }
}

#[async_trait]
pub trait Bridge: Send + Sync {
    /// The pointer sources this bridge serves (`Pointer::source()`).
    fn sources(&self) -> &'static [&'static str];

    /// The follow views this bridge accepts, first = default.
    fn views(&self) -> &'static [&'static str];

    /// Stage 1: this source's candidates in ONE partition for the query.
    /// The bridge applies its own residual filters and decides whether
    /// the spec's record vocabulary makes it irrelevant (a filtered query
    /// asks for records only).
    async fn find(
        &self,
        brain: &AttachedBrain<'_>,
        query_dense: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<Found>>;

    /// Blend priors for a candidate: (confidence, utility).
    fn priors(&self, brain: &AttachedBrain<'_>, found: &Found) -> Result<(f32, f32)>;

    /// Backfill: build the envelope — the SOURCE answers, live. `None`
    /// drops the candidate (its row vanished, its version was superseded
    /// between find and assemble).
    async fn assemble(
        &self,
        stores: &[AttachedBrain<'_>],
        brain_idx: usize,
        found: &Found,
        score: f32,
    ) -> Result<Option<Envelope>>;

    /// Source-native progressive disclosure of one pointer, under a
    /// budget. Side-effect-free by contract.
    async fn follow(
        &self,
        brain: &AttachedBrain<'_>,
        pointer: &Pointer,
        view: Option<&str>,
        opts: &FollowOpts,
    ) -> Result<Value>;
}

pub static CHUNK_BRIDGE: ChunkBridge = ChunkBridge;
pub static ROW_BRIDGE: RowBridge = RowBridge;

/// The closed bridge set, in pool order.
pub fn bridges() -> [&'static dyn Bridge; 2] {
    [&CHUNK_BRIDGE, &ROW_BRIDGE]
}

/// The bridge that serves a pointer's source.
pub fn bridge_for(pointer: &Pointer) -> &'static dyn Bridge {
    let src = pointer.source();
    bridges()
        .into_iter()
        .find(|b| b.sources().contains(&src))
        .expect("every pointer source has a bridge")
}

/// Follow a pointer: dispatch on its source.
pub async fn follow(
    brain: &AttachedBrain<'_>,
    pointer: &Pointer,
    view: Option<&str>,
    opts: &FollowOpts,
) -> Result<Value> {
    bridge_for(pointer).follow(brain, pointer, view, opts).await
}
