//! Ledger → vector-space projections (DESIGN-v1 §6): an item's STABLE
//! description is embedded into `state_index` so search can find it; the
//! live SQL row answers at assembly. The projection is a derived index,
//! never authority — a failed projection is warned and reconciled, not a
//! failed write, and the reconcile is driven by the description hash so
//! it needs no marker to survive a crash.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use brain_embed::codec::colbert_to_f16_bytes;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::content_hash;
use brain_store::knowledge::now_ts;
use brain_store::{ItemFilter, Knowledge, Partition, StateRow};

use crate::tools::Result;

/// The daemon's embedding pair, passed together to every projection call.
#[derive(Clone)]
pub struct Projector {
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
}

/// One item's back-reference in `state_index`.
pub fn item_ref(id: i64) -> String {
    format!("items:{id}")
}

impl Projector {
    /// Project an item's description into the brain's vector space (§6):
    /// the stable part only — volatile fields are never embedded, so a
    /// status flip costs zero re-embeds and search can never surface a
    /// stale status. An empty description has no projection.
    pub async fn project_item(
        &self,
        knowledge: &Knowledge,
        id: i64,
        description: &str,
    ) -> Result<()> {
        let item_ref = item_ref(id);
        if description.trim().is_empty() {
            knowledge.delete_state_projection(&item_ref).await?;
            return Ok(());
        }
        let text = description.to_string();
        // Dense is required — without it the row cannot be found at all —
        // so its failure is the caller's to reconcile later. ColBERT is
        // rerank-only: an empty matrix (scores 0) keeps the row findable.
        let dense = self
            .embedder
            .embed_docs(std::slice::from_ref(&text))
            .await?
            .remove(0);
        // The matrix is optional (§9): a failed encode projects dense-only
        // and the row reranks neutrally.
        let mat = match self.encoder.encode_docs(std::slice::from_ref(&text)).await {
            Ok(mut m) => Some(m.remove(0)),
            Err(e) => {
                tracing::warn!(error = %e, item = id, "colbert encode failed; projecting dense-only");
                None
            }
        };
        knowledge
            .upsert_state_projection(&StateRow {
                item_ref,
                text,
                dense: Some(dense),
                colbert: mat.as_ref().map(colbert_to_f16_bytes),
                colbert_tokens: mat.as_ref().map_or(0, |m| m.tokens() as i32),
                description_hash: content_hash(description),
                embedded_at: now_ts(),
            })
            .await?;
        Ok(())
    }

    /// Bring `state_index` in line with the ledger: every item whose live
    /// description hash differs from its projection (or has none) is
    /// re-projected; projections without a row are dropped. Returns how
    /// many projections changed. Hash-driven, so it is correct after any
    /// crash or embed failure without a durable marker. Callers hold the
    /// brain's write lock (or own the handle exclusively, at open).
    pub async fn reconcile(&self, partition: &Partition, knowledge: &Knowledge) -> Result<usize> {
        let items = partition.item_list(&ItemFilter::default())?;
        let mut projected: std::collections::HashMap<String, String> =
            knowledge.state_projections().await?.into_iter().collect();
        let mut changed = 0;
        for item in &items {
            let r = item_ref(item.id);
            let stored = projected.remove(&r);
            let wanted =
                (!item.description.trim().is_empty()).then(|| content_hash(&item.description));
            if stored != wanted {
                self.project_item(knowledge, item.id, &item.description)
                    .await?;
                changed += 1;
            }
        }
        for (orphan, _) in projected {
            knowledge.delete_state_projection(&orphan).await?;
            changed += 1;
        }
        Ok(changed)
    }
}

/// Per-brain "a projection may be stale" flag: set when a projection
/// fails, cleared by a successful reconcile. Purely an optimization — the
/// hash-driven reconcile at open catches everything the flag would have.
#[derive(Default)]
pub struct ProjectionDirty(AtomicBool);

impl ProjectionDirty {
    pub fn mark(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
