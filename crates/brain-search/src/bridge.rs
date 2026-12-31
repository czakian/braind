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
use brain_core::{BrainName, Pointer};
use brain_store::{QueryResult, SearchSpec};
use serde_json::{json, Value};

use crate::bridges::view::{ViewBridge, VIEW_KIND};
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
    /// M5: BM25 sparse score when the lexical leg scored this candidate;
    /// `None` = missing channel, scored neutrally in fusion.
    pub sparse: Option<f32>,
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
    /// M3: the `query_ref` a search envelope carried; verified against
    /// the stored view query on a view `result` follow.
    pub query_ref: Option<String>,
}

impl Default for FollowOpts {
    fn default() -> Self {
        FollowOpts {
            before: 2,
            after: 2,
            section: None,
            budget_tokens: None,
            offset: 0,
            query_ref: None,
        }
    }
}

/// How the view bridge reaches the partition a view's query names — the
/// driver's pre-set access (§9), which need not be attached: a descriptor
/// in a project brain may describe a plan's ledger. The daemon resolves
/// canonical names against its catalog; [`AttachedViews`] (tests, evals)
/// resolves against the attached set.
#[async_trait]
pub trait ViewRunner: Send + Sync {
    /// The local spelling of a canonical brain name — what the agent sees.
    fn localize(&self, canonical: &BrainName) -> BrainName;

    /// Run a bounded, read-only preview of a view's query against the
    /// partition `canonical` names (`Partition::query_preview`).
    async fn preview(
        &self,
        canonical: &BrainName,
        sql: &str,
        params: &[Value],
        rows: usize,
        bytes: usize,
    ) -> Result<QueryResult>;
}

/// A [`ViewRunner`] over the attached partitions only: a view naming a
/// partition outside them reports that it is not attached.
pub struct AttachedViews<'a>(pub &'a [AttachedBrain<'a>]);

#[async_trait]
impl ViewRunner for AttachedViews<'_> {
    fn localize(&self, canonical: &BrainName) -> BrainName {
        self.0
            .iter()
            .find(|s| &s.canonical == canonical)
            .map(|s| s.brain.clone())
            .unwrap_or_else(|| canonical.clone())
    }

    async fn preview(
        &self,
        canonical: &BrainName,
        sql: &str,
        params: &[Value],
        rows: usize,
        bytes: usize,
    ) -> Result<QueryResult> {
        let store = self
            .0
            .iter()
            .find(|s| &s.canonical == canonical)
            .ok_or_else(|| crate::error::not_found(format!("brain {canonical} is not attached")))?;
        Ok(store.partition.query_preview(
            sql,
            params,
            rows,
            bytes,
            crate::bridges::view::PREVIEW_TIMEOUT,
        )?)
    }
}

/// What assembly sees: the attached partitions and the way out to a
/// view's configured partition.
pub struct Space<'a> {
    pub stores: &'a [AttachedBrain<'a>],
    pub views: &'a dyn ViewRunner,
}

#[async_trait]
pub trait Bridge: Send + Sync {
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

    /// M5 lexical stage: sparse-scored candidates in ONE partition.
    /// Default: no lexical channel (rows/views find nothing lexically).
    async fn find_lexical(
        &self,
        _brain: &AttachedBrain<'_>,
        _query: &str,
        _spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        Ok(vec![])
    }

    /// Blend priors for a candidate: (confidence, utility).
    fn priors(&self, brain: &AttachedBrain<'_>, found: &Found) -> Result<(f32, f32)>;

    /// Backfill: build the envelope — the SOURCE answers, live. `None`
    /// drops the candidate (its row vanished, its version was superseded
    /// between find and assemble).
    async fn assemble(
        &self,
        space: &Space<'_>,
        brain_idx: usize,
        found: &Found,
        score: f32,
    ) -> Result<Option<Envelope>>;

    /// Source-native progressive disclosure of one pointer, under a
    /// budget. The pointer's partition is `space.stores[brain_idx]`; the
    /// others are searched for what cites it. Side-effect-free by contract.
    async fn follow(
        &self,
        space: &Space<'_>,
        brain_idx: usize,
        pointer: &Pointer,
        view: Option<&str>,
        opts: &FollowOpts,
    ) -> Result<Value>;
}

pub static CHUNK_BRIDGE: ChunkBridge = ChunkBridge;
pub static VIEW_BRIDGE: ViewBridge = ViewBridge;
pub static ROW_BRIDGE: RowBridge = RowBridge;

/// The closed bridge set, in pool order: corpus, view, row (§9 — three,
/// then stop until they say the abstraction is real).
pub fn bridges() -> [&'static dyn Bridge; 3] {
    [&CHUNK_BRIDGE, &VIEW_BRIDGE, &ROW_BRIDGE]
}

/// The bridge that serves a pointer: rows go to the row bridge; a record
/// or chunk pointer goes to the view bridge when its record is a `view`
/// (a descriptor's payload is its query's result), to the corpus bridge
/// otherwise.
pub fn bridge_for(pointer: &Pointer, record_kind: Option<&str>) -> &'static dyn Bridge {
    match pointer {
        Pointer::Row { .. } => &ROW_BRIDGE,
        _ if record_kind == Some(VIEW_KIND) => &VIEW_BRIDGE,
        _ => &CHUNK_BRIDGE,
    }
}

/// A hard-forgotten entity answers every follow, whatever the view, with
/// this marker and nothing else.
async fn forgotten_marker(brain: &AttachedBrain<'_>, pointer: &Pointer) -> Result<Option<Value>> {
    let (Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. }) = pointer else {
        return Ok(None);
    };
    let Some(shadow) = brain.partition.resolve(entity)? else {
        return Ok(None);
    };
    if !shadow.tombstoned {
        return Ok(None);
    }
    let tombstone = crate::bridges::chunk::current_record(brain, &shadow).await?;
    Ok(tombstone.is_forgotten().then(|| {
        json!({
            "ref": Pointer::record(brain.brain.clone(), entity).to_string(),
            "forgotten": true,
            "tombstoned": true,
            "kind": tombstone.kind,
            "reason": tombstone.reason,
            "rev": tombstone.rev,
            "created_at": tombstone.created_at,
        })
    }))
}

/// Follow a pointer: dispatch on its source — and, for a record, on its
/// kind, read from the current version.
pub async fn follow(
    space: &Space<'_>,
    brain_idx: usize,
    pointer: &Pointer,
    view: Option<&str>,
    opts: &FollowOpts,
) -> Result<Value> {
    if let Some(marker) = forgotten_marker(&space.stores[brain_idx], pointer).await? {
        return Ok(marker);
    }
    // Both record kinds share these reads. The view bridge delegates them
    // to the corpus bridge and translates a descriptor's query for display.
    // No routing lookup (second full records scan) is needed.
    if !matches!(pointer, Pointer::Row { .. })
        && matches!(view, Some("record" | "evidence" | "chain" | "backlinks"))
    {
        return VIEW_BRIDGE
            .follow(space, brain_idx, pointer, view, opts)
            .await;
    }
    let kind = match pointer {
        Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. } => {
            crate::bridges::chunk::current_kind(&space.stores[brain_idx], entity).await?
        }
        Pointer::Row { .. } => None,
    };
    bridge_for(pointer, kind.as_deref())
        .follow(space, brain_idx, pointer, view, opts)
        .await
}
