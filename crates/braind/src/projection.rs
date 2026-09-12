//! Row → vector-space projections (DESIGN-v1 §6): a row's STABLE text
//! (an item's description, a document's `project` fields) is embedded
//! into `state_index` so search can find it; the live row answers at
//! assembly. The projection is a derived index, never authority — a
//! failed projection is warned and reconciled, not a failed write, and
//! the reconcile is driven by the text hash so it needs no marker to
//! survive a crash.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use brain_embed::write::embed_texts;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::content_hash;
use brain_store::knowledge::now_ts;
use brain_store::{Knowledge, Partition, StateRow};

use crate::tools::{Result, ToolError};

/// The daemon's embedding pair, passed together to every projection call.
#[derive(Clone)]
pub struct Projector {
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
}

/// The ledger row's back-reference in `state_index`.
pub fn item_ref(id: i64) -> String {
    format!("items:{id}")
}

impl Projector {
    /// Project one row's text under its `row_ref`. Empty text means no
    /// projection (the old one, if any, is dropped). Goes through the
    /// ONE write-time embedding path: a missing matrix is fine (the row
    /// reranks neutrally); a missing dense vector is an error for the
    /// caller to defer — without it the row cannot be found at all.
    pub async fn project_row(
        &self,
        knowledge: &Knowledge,
        row_ref: &str,
        text: &str,
    ) -> Result<()> {
        if text.trim().is_empty() {
            knowledge.delete_state_projection(row_ref).await?;
            return Ok(());
        }
        let embedded = embed_texts(
            self.embedder.as_ref(),
            self.encoder.as_ref(),
            std::slice::from_ref(&text.to_string()),
        )
        .await
        .remove(0);
        let Some(dense) = embedded.dense else {
            return Err(ToolError::Refused(format!(
                "dense embedding unavailable for {row_ref}; projection deferred"
            )));
        };
        knowledge
            .upsert_state_projection(&StateRow {
                row_ref: row_ref.to_string(),
                text: text.to_string(),
                dense: Some(dense),
                colbert: embedded.colbert,
                colbert_tokens: embedded.colbert_tokens,
                description_hash: content_hash(text),
                embedded_at: now_ts(),
            })
            .await?;
        Ok(())
    }

    /// Project an item's description (§6): the stable part only —
    /// volatile fields are never embedded, so a status flip costs zero
    /// re-embeds and search can never surface a stale status.
    pub async fn project_item(
        &self,
        knowledge: &Knowledge,
        id: i64,
        description: &str,
    ) -> Result<()> {
        self.project_row(knowledge, &item_ref(id), description)
            .await
    }

    /// Bring `state_index` in line with the exact plane: every row whose
    /// live projected text hash differs from its projection (or has
    /// none) is re-projected; projections without a row are dropped.
    /// Covers the ledger AND every collection with `project` fields.
    /// Returns how many projections changed. Hash-driven, so it is
    /// correct after any crash or embed failure without a durable
    /// marker. Callers hold the brain's write lock (or own the handle
    /// exclusively, at open).
    pub async fn reconcile(&self, partition: &Partition, knowledge: &Knowledge) -> Result<usize> {
        let mut wanted: Vec<(String, String)> = partition.ledger().projection_texts()?;
        wanted.extend(partition.collections().projection_texts()?);
        let mut projected: HashMap<String, String> =
            knowledge.state_projections().await?.into_iter().collect();
        let mut changed = 0;
        for (row_ref, text) in &wanted {
            let stored = projected.remove(row_ref);
            if stored.as_deref() != Some(content_hash(text).as_str()) {
                self.project_row(knowledge, row_ref, text).await?;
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
