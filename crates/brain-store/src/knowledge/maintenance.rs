//! Table maintenance and hard forget: the operations that remove bytes.
//!
//! Lance never rewrites in place. An append adds a fragment and a table
//! version, and a delete only marks rows, so earlier versions keep every
//! row readable until compaction rewrites the fragments and pruning removes
//! the old versions and their files.

use std::path::Path;

use lancedb::table::{CompactionOptions, Duration, OptimizeAction};
use lancedb::Table;
use serde::Serialize;

use super::{
    detached, heal, now_ts, publish_inner, safe_id, Knowledge, Partition, RecordRow, Result,
    StoreError,
};
use crate::partition::LANCE_STAGING_DIR;

/// Fragments in any one table beyond which an open compacts it. Every
/// write adds one, and a search scans them all; compaction rewrites a whole
/// table, so it is not worth doing for a few.
pub const MAINTENANCE_FRAGMENT_THRESHOLD: usize = 128;

/// The directory `braind reembed` moves the live tables to mid-swap.
const REEMBED_OLD: &str = "knowledge.lance.reembed-old";

/// How much one Lance table has accumulated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TableFootprint {
    pub fragments: usize,
    pub versions: usize,
}

/// [`TableFootprint`] of each of the three tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Footprint {
    pub records: TableFootprint,
    pub chunks: TableFootprint,
    pub state_index: TableFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MaintenanceReport {
    pub before: Footprint,
    pub after: Footprint,
}

/// What [`hard_forget`] achieved once the content-free tombstone published.
#[derive(Debug)]
pub enum HardForget {
    /// Nothing of the content remains.
    Removed,
    /// Reads answer with the forgotten marker, but old bytes remain; the
    /// intent is kept and the next open or retry removes them.
    Pending(StoreError),
}

async fn fragments(table: &Table) -> Result<usize> {
    let native = table
        .as_native()
        .ok_or_else(|| StoreError::Arrow(format!("{} is not a local table", table.name())))?;
    Ok(native.count_fragments().await?)
}

async fn table_footprint(table: &Table) -> Result<TableFootprint> {
    Ok(TableFootprint {
        fragments: fragments(table).await?,
        versions: table.list_versions().await?.len(),
    })
}

impl Knowledge {
    fn tables(&self) -> [&Table; 3] {
        [&self.records, &self.chunks, &self.state_index]
    }

    pub async fn footprint(&self) -> Result<Footprint> {
        let _files = self.files.read().await;
        Ok(Footprint {
            records: table_footprint(&self.records).await?,
            chunks: table_footprint(&self.chunks).await?,
            state_index: table_footprint(&self.state_index).await?,
        })
    }

    /// Rewrite every fragment that is small or carries deletions, then
    /// remove every table version but the latest with the files only they
    /// reference. `reindex` also retrains the dense index, whose files hold
    /// vectors of the rows it was built over.
    ///
    /// No other write may be in flight: files no version references yet are
    /// removed too.
    async fn compact_and_prune(&self, reindex: bool) -> Result<()> {
        let _files = self.files.write().await;
        for table in self.tables() {
            table
                .optimize(OptimizeAction::Compact {
                    options: CompactionOptions {
                        materialize_deletions_threshold: 0.0,
                        ..Default::default()
                    },
                    remap_options: None,
                })
                .await?;
        }
        if reindex {
            self.rebuild_vector_index().await?;
        }
        for table in self.tables() {
            table
                .optimize(OptimizeAction::Prune {
                    // A horizon ahead of now, so that a clock stepped back
                    // since a commit still prunes it.
                    older_than: Some(Duration::days(-1)),
                    delete_unverified: Some(true),
                    error_if_tagged_old_versions: Some(false),
                })
                .await?;
        }
        *self.write_lookup.lock().await = Default::default();
        Ok(())
    }

    /// Delete an entity's chunks, and its record versions other than `keep`.
    async fn delete_history(&self, entity_id: &str, keep: Option<&str>) -> Result<()> {
        let entity = format!("entity_id = '{}'", safe_id(entity_id)?);
        let versions = match keep {
            Some(v) => format!("{entity} AND version_id != '{}'", safe_id(v)?),
            None => entity.clone(),
        };
        self.records.delete(&versions).await?;
        self.chunks.delete(&entity).await?;
        Ok(())
    }
}

/// Run `change` on the tables, then compact and prune them, keeping the
/// freshness stamp true: it moves with the records version only if it
/// matched before, so indexes that were already stale stay marked stale.
async fn rewrite<F>(
    partition: &Partition,
    knowledge: &Knowledge,
    reindex: bool,
    change: F,
) -> Result<()>
where
    F: std::future::Future<Output = Result<()>>,
{
    partition.check_writable()?;
    let aligned = partition.lance_version()? == Some(knowledge.records_version().await?);
    change.await?;
    knowledge.compact_and_prune(reindex).await?;
    if aligned {
        partition.set_lance_version(knowledge.records_version().await?)?;
    }
    Ok(())
}

async fn maintain_held(partition: &Partition, knowledge: &Knowledge) -> Result<MaintenanceReport> {
    let before = knowledge.footprint().await?;
    rewrite(partition, knowledge, false, async { Ok(()) }).await?;
    Ok(MaintenanceReport {
        before,
        after: knowledge.footprint().await?,
    })
}

/// Compact and prune the three Lance tables and re-stamp the recorded Lance
/// version. The caller holds the brain's write lock.
pub async fn maintain(partition: &Partition, knowledge: &Knowledge) -> Result<MaintenanceReport> {
    detached(partition, knowledge, |p, k| async move {
        maintain_held(&p, &k).await
    })
    .await
}

/// [`maintain`] for a partition nothing else has open (`braind maintain`,
/// daemon stopped): recovery first, then compaction.
pub async fn maintain_at(brains_dir: &Path, dir: &Path) -> Result<MaintenanceReport> {
    let partition = Partition::open_in(brains_dir, dir)?;
    // Opening the live path mid-swap would create empty tables in place of
    // the ones moved aside.
    if dir.join(REEMBED_OLD).exists() {
        return Err(StoreError::InvalidManifest {
            path: dir.display().to_string(),
            detail: "an interrupted `braind reembed` must be finished first".into(),
        });
    }
    let dim = partition.manifest()?.model_dim;
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), dim).await?;
    let before = knowledge.footprint().await?;
    heal(&partition, &knowledge).await?;
    let report = maintain(&partition, &knowledge).await?;
    Ok(MaintenanceReport { before, ..report })
}

/// Compact and prune if any table has passed
/// [`MAINTENANCE_FRAGMENT_THRESHOLD`]. It only saves work later, so a failure
/// is logged. A long backlog takes minutes, so it is not part of [`heal`]: the
/// caller holds the brain's write lock and nothing other brains wait for.
pub async fn compact_if_fragmented(partition: &Partition, knowledge: &Knowledge) {
    let compact = async {
        for table in knowledge.tables() {
            if fragments(table).await? > MAINTENANCE_FRAGMENT_THRESHOLD {
                maintain_held(partition, knowledge).await?;
                break;
            }
        }
        Ok::<_, StoreError>(())
    };
    if let Err(e) = compact.await {
        tracing::warn!(error = %e, "compaction at open failed; the partition stays fragmented");
    }
}

async fn current_row(knowledge: &Knowledge, version_id: &str) -> Result<RecordRow> {
    knowledge
        .fetch_records(std::slice::from_ref(&version_id.to_string()))
        .await?
        .pop()
        .ok_or_else(|| StoreError::Arrow(format!("version {version_id} vanished")))
}

/// Physically remove entities whose current version is a content-free
/// tombstone (or which were never published), then clear their intents.
/// Each entity comes as (the id its intent names, its own id).
async fn remove_forgotten(
    partition: &Partition,
    knowledge: &Knowledge,
    entities: &[(String, String)],
) -> Result<()> {
    rewrite(partition, knowledge, true, async {
        for (_, entity) in entities {
            let keep = match partition.resolve(entity)? {
                Some(shadow) => {
                    // Never delete around a version that still has content.
                    let row = current_row(knowledge, &shadow.current_version_id).await?;
                    if !row.is_forgotten() {
                        return Err(StoreError::InvalidPublication(format!(
                            "entity {entity} is not at a hard forget's tombstone"
                        )));
                    }
                    Some(row.version_id)
                }
                None => None,
            };
            knowledge.delete_history(entity, keep.as_deref()).await?;
        }
        Ok(())
    })
    .await?;
    let staging = partition.dir().join(LANCE_STAGING_DIR);
    if staging.exists() {
        std::fs::remove_dir_all(staging)?;
    }
    for (_, entity) in entities {
        partition.purge_forgotten(entity)?;
    }
    partition.scrub()?;
    for (intent, _) in entities {
        partition.clear_hard_forget(intent)?;
    }
    Ok(())
}

/// Forget an entity physically (DESIGN-v1 §8.2): record the intent, publish
/// the content-free form of `tombstone`, then delete every other version and
/// chunk, compact and prune the tables, and purge the exact plane. The
/// caller holds the brain's write lock; the sequence runs to completion even
/// if this future is dropped, and after a crash [`heal`] finishes it.
///
/// An error means either that nothing changed, or that the tombstone reached
/// the records table without being indexed, in which case the intent survives
/// and the next open completes the removal.
pub async fn hard_forget(
    partition: &Partition,
    knowledge: &Knowledge,
    tombstone: RecordRow,
) -> Result<HardForget> {
    detached(partition, knowledge, |p, k| async move {
        let entity = tombstone.entity_id.clone();
        safe_id(&entity)?;
        // The intent lands first: the reverse order could lose a request the
        // caller was told succeeded.
        p.mark_hard_forget_because(&entity, tombstone.reason.as_deref().unwrap_or_default())?;
        let version = tombstone.version_id.clone();
        if let Err(e) = publish_inner(&p, &k, tombstone.forgotten(), vec![], true).await {
            // Roll back only a tombstone that is provably not there.
            if matches!(k.get_version_meta(&version).await, Ok(None)) {
                if let Err(c) = p.clear_hard_forget(&entity) {
                    tracing::warn!(error = %c, entity, "could not roll back hard-forget intent; the next open completes it");
                }
            }
            return Err(e);
        }
        let intent = [(entity.clone(), entity)];
        Ok(match remove_forgotten(&p, &k, &intent).await {
            Ok(()) => HardForget::Removed,
            Err(e) => HardForget::Pending(e),
        })
    })
    .await
}

/// Complete every surviving hard-forget intent. Publishing a missing
/// tombstone must succeed, since until it does the content is still served;
/// a failed removal of old bytes is logged and retried at the next open.
pub(super) async fn finish_hard_forgets(
    partition: &Partition,
    knowledge: &Knowledge,
) -> Result<()> {
    let mut entities = Vec::new();
    for intent in partition.hard_forgets()? {
        let Some(shadow) = partition.resolve(&intent)? else {
            entities.push((intent.clone(), intent));
            continue;
        };
        let mut row = current_row(knowledge, &shadow.current_version_id).await?;
        if !row.is_forgotten() {
            let reason = partition
                .hard_forget_reason(&intent)?
                .or_else(|| row.reason.take().filter(|_| row.tombstone))
                .unwrap_or_else(|| "hard forget".into());
            row.reason = Some(reason);
            row.version_id = ulid::Ulid::new().to_string();
            row.created_at = now_ts();
            row.origin = "{}".into();
            publish_inner(partition, knowledge, row.forgotten(), vec![], true).await?;
        }
        entities.push((intent, shadow.entity_id));
    }
    if entities.is_empty() {
        return Ok(());
    }
    if let Err(e) = remove_forgotten(partition, knowledge, &entities).await {
        tracing::warn!(error = %e, "hard forget incomplete; retried at the next open");
    }
    Ok(())
}
