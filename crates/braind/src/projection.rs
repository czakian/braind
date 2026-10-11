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
    /// Hash-driven, so it is correct after any crash or embed failure
    /// without a durable marker. Failures are ISOLATED per row: one
    /// unembeddable row is counted and skipped, never allowed to block the
    /// rows after it or the orphan sweep (it would otherwise block them on
    /// every attempt, forever). Callers hold the brain's write lock (or own
    /// the handle exclusively, at open).
    pub async fn reconcile(
        &self,
        partition: &Partition,
        knowledge: &Knowledge,
    ) -> Result<ReconcileReport> {
        let mut wanted: Vec<(String, String)> = partition.ledger().projection_texts()?;
        wanted.extend(partition.collections().projection_texts()?);
        let mut projected: HashMap<String, String> =
            knowledge.state_projections().await?.into_iter().collect();
        let mut report = ReconcileReport::default();
        for (row_ref, text) in &wanted {
            let stored = projected.remove(row_ref);
            if stored.as_deref() != Some(content_hash(text).as_str()) {
                match self.project_row(knowledge, row_ref, text).await {
                    Ok(()) => report.changed += 1,
                    Err(e) => {
                        tracing::warn!(row_ref, error = %e, "projection failed; skipped, still deferred");
                        report.failed += 1;
                    }
                }
            }
        }
        for (orphan, _) in projected {
            knowledge.delete_state_projection(&orphan).await?;
            report.changed += 1;
        }
        Ok(report)
    }
}

/// What one reconcile did: projections rebuilt or dropped, and rows whose
/// projection could not be built (still stale; the brain stays dirty).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileReport {
    pub changed: usize,
    pub failed: usize,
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

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use brain_core::{BrainName, HostOrigin};
    use brain_embed::hash_embed::HashEmbedder;
    use brain_embed::{EmbedError, ModelId, TokenMatrix};
    use brain_store::{Manifest, NewItem};

    /// Dense embedding fails for any text containing "poison" (the batch
    /// call fails, and so does that text's per-text retry).
    struct Picky(HashEmbedder);

    #[async_trait]
    impl Embedder for Picky {
        fn id(&self) -> &ModelId {
            Embedder::id(&self.0)
        }
        fn dim(&self) -> usize {
            self.0.dim()
        }
        async fn embed_docs(&self, texts: &[String]) -> brain_embed::Result<Vec<Vec<f32>>> {
            if texts.iter().any(|t| t.contains("poison")) {
                return Err(EmbedError::Backend("poisoned text".into()));
            }
            self.0.embed_docs(texts).await
        }
        async fn embed_query(&self, text: &str) -> brain_embed::Result<Vec<f32>> {
            self.0.embed_query(text).await
        }
    }

    #[async_trait]
    impl LateInteractionEncoder for Picky {
        fn id(&self) -> &ModelId {
            LateInteractionEncoder::id(&self.0)
        }
        async fn encode_doc(&self, text: &str) -> brain_embed::Result<TokenMatrix> {
            self.0.encode_doc(text).await
        }
        async fn encode_query(&self, text: &str) -> brain_embed::Result<TokenMatrix> {
            self.0.encode_query(text).await
        }
    }

    #[tokio::test]
    async fn one_unembeddable_row_never_blocks_the_rest_of_a_reconcile() {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(
            &dir.path().join("b"),
            &Manifest {
                brain: BrainName::parse("plan/b").unwrap(),
                description: String::new(),
                origin: HostOrigin::new("tester", "testhost").unwrap(),
                model: "hash".into(),
                model_revision: "r".into(),
                model_dim: 64,
                pinned: false,
                default_window_days: None,
                created_at: chrono::Utc::now(),
            },
        )
        .unwrap();
        let k = Knowledge::open_or_create(&p.lance_dir(), 64).await.unwrap();
        let add = |title: &str, description: &str| NewItem {
            item_type: "task".into(),
            title: title.into(),
            description: description.into(),
            ..Default::default()
        };
        // The poisoned row sorts FIRST — the old reconcile stopped there.
        p.ledger()
            .add(&add("a", "poison pill description"), "t")
            .unwrap();
        p.ledger()
            .add(&add("b", "a perfectly healthy description"), "t")
            .unwrap();
        let picky = Arc::new(Picky(HashEmbedder::new(64)));
        let projector = Projector {
            embedder: picky.clone(),
            encoder: picky,
        };
        // An orphan projection the sweep must still drop.
        projector
            .project_row(&k, "items:99", "an orphaned projection")
            .await
            .unwrap();

        let report = projector.reconcile(&p, &k).await.unwrap();
        assert_eq!(
            report,
            ReconcileReport {
                changed: 2,
                failed: 1
            }
        );
        let refs: Vec<String> = k
            .state_projections()
            .await
            .unwrap()
            .into_iter()
            .map(|(r, _)| r)
            .collect();
        assert_eq!(refs, vec!["items:2".to_string()]);
    }
}
