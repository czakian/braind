//! `braind reembed <brain>` (DESIGN-v1 §5, §12): rebuild a partition's
//! semantic plane under the host's model — the model-migration path, and
//! the repair for a stale knowledge format. Nothing authoritative is lost:
//! every record version is carried over verbatim (ids, revs, times), the
//! current versions are re-chunked with the current chunker and re-embedded,
//! the row projections are rebuilt from the exact plane, and the derived
//! indexes from the records.
//!
//! A rebuild replaces a working index, so it refuses to swap in one that is
//! missing vectors: any chunk without a dense vector refuses it, and any
//! chunk or projection without a ColBERT matrix does too unless
//! [`ReembedOptions::allow_missing_matrices`] is set.
//!
//! The rebuild happens beside the live tables and swaps in by renames:
//! (1) build `knowledge.lance.reembed-new`; (2) move the live tables to
//! `knowledge.lance.reembed-old`; (3) move the new ones into place;
//! (4) drop the old. Every interrupted state is resumable by running the
//! command again, and the daemon refuses to open a partition caught
//! between (2) and (3).

use std::collections::HashMap;
use std::path::Path;

use brain_core::chunk::{chunk_body, Chunk};
use brain_core::BrainName;
use brain_embed::EmbedError;
use brain_store::knowledge::{denormalize, scan_all_records, KNOWLEDGE_FORMAT};
use brain_store::{heal, ChunkRow, Knowledge, Partition, RecordRow};
use serde::Serialize;

use crate::state::AppState;
use crate::tools::{build_chunk_rows, embed_pieces, EMBED_BATCH};

/// The live tables during a swap.
pub const REEMBED_OLD: &str = "knowledge.lance.reembed-old";
/// The tables being built.
pub const REEMBED_NEW: &str = "knowledge.lance.reembed-new";
/// Versions, or chunks, appended per Lance commit.
const BATCH: usize = 512;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReembedOptions {
    /// Swap in the rebuild even if the late-interaction encoder failed for
    /// some texts. Those rows are still found by their dense vector but
    /// rerank neutrally.
    pub allow_missing_matrices: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ReembedReport {
    pub brain: String,
    /// The pin the partition had, and the one it has now.
    pub from_model: String,
    pub to_model: String,
    pub versions: usize,
    /// Current, live versions re-embedded.
    pub embedded: usize,
    pub chunks: usize,
    pub projections: usize,
    /// Rebuilt chunks and row projections that have no ColBERT matrix
    /// (zero unless the rebuild was allowed to proceed without them).
    pub chunks_without_matrix: usize,
    pub projections_without_matrix: usize,
    /// An interrupted earlier run this one finished or rolled back first.
    pub resumed: Option<&'static str>,
}

/// M8: one brain's IVF index report (`braind index`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IndexReport {
    pub brain: String,
    /// "built" | "rebuilt" | "already-indexed" | "skipped-no-chunks"
    pub action: String,
    pub indexed_rows: usize,
    pub unindexed_rows: usize,
    pub index_segments: u32,
}

/// Standalone IVF build/refresh for one brain (no AppState, no
/// models: the index is over stored dense vectors). The caller holds
/// the home lock (daemon stopped), like `reembed`.
pub async fn index_at(
    home: &brain_store::BraindHome,
    name: &BrainName,
    rebuild: bool,
) -> Result<IndexReport, String> {
    let dir = home.brain_dir(name);
    // Mirror the daemon's interrupted-reembed guard (state.rs):
    // a mid-swap brain (REEMBED_OLD present) is REFUSED, never
    // resumed here — finishing a swap also requires the model-pin /
    // format stamps and heal that only `braind reembed` performs
    // after its mv, and open_or_create at the live path would create
    // fresh empty tables in place of the moved-aside ones.
    if dir.join(REEMBED_OLD).exists() {
        return Err(format!(
            "{name}: an interrupted `braind reembed` left {REEMBED_OLD} — run `braind reembed {name}` (daemon stopped) to finish it"
        ));
    }
    // A staging build that never reached the swap is safe to discard.
    resume(&dir)?;
    let partition = Partition::open(&dir).map_err(|e| format!("{name}: {e}"))?;
    let manifest = partition.manifest().map_err(|e| e.to_string())?;
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), manifest.model_dim)
        .await
        .map_err(|e| e.to_string())?;
    // Skip brains with no embeddable vectors (empty, or every
    // chunk's embed failed — dense IS NULL): IVF training has
    // nothing to train on and would fail inside Lance.
    if knowledge
        .chunk_count(Some("dense IS NOT NULL".into()))
        .await
        .map_err(|e| e.to_string())?
        == 0
    {
        return Ok(IndexReport {
            brain: name.to_string(),
            action: "skipped-no-chunks".into(),
            indexed_rows: 0,
            unindexed_rows: 0,
            index_segments: 0,
        });
    }
    let action = if rebuild
        && knowledge
            .rebuild_vector_index()
            .await
            .map_err(|e| e.to_string())?
    {
        "rebuilt"
    } else if knowledge
        .build_vector_index()
        .await
        .map_err(|e| e.to_string())?
    {
        "built"
    } else {
        "already-indexed"
    };
    let (indexed_rows, unindexed_rows, index_segments) = knowledge
        .vector_index_stats()
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or((0, 0, 0));
    Ok(IndexReport {
        brain: name.to_string(),
        action: action.into(),
        indexed_rows,
        unindexed_rows,
        index_segments,
    })
}

fn rm_dir(p: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn mv(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| format!("{} → {}: {e}", from.display(), to.display()))
}

/// Bring a partition directory out of any interrupted swap.
fn resume(dir: &Path) -> Result<Option<&'static str>, String> {
    let (live, old, new) = (
        dir.join(brain_store::partition::LANCE_DIR),
        dir.join(REEMBED_OLD),
        dir.join(REEMBED_NEW),
    );
    Ok(match (live.exists(), old.exists(), new.exists()) {
        // Between (2) and (3): the new tables were complete before the
        // live ones moved — finish the swap.
        (false, true, true) => {
            mv(&new, &live)?;
            rm_dir(&old)?;
            Some("finished an interrupted swap")
        }
        // The new tables never existed: put the old ones back.
        (false, true, false) => {
            mv(&old, &live)?;
            Some("restored the tables an interrupted swap moved aside")
        }
        // Between (3) and (4): only the cleanup is left.
        (true, true, _) => {
            rm_dir(&old)?;
            rm_dir(&new)?;
            Some("removed the old tables of a finished swap")
        }
        // A build that never reached the swap.
        (true, false, true) => {
            rm_dir(&new)?;
            Some("discarded an unfinished rebuild")
        }
        _ => None,
    })
}

/// Standalone dry-run (no AppState, no model): the CLI's `--dry-run`
/// path, which must not load models or take the daemon lock to count.
pub async fn reembed_dry_run_at(
    home: &brain_store::BraindHome,
    name: &BrainName,
) -> Result<ReembedReport, String> {
    let dir = home.brain_dir(name);
    dry_run_count(&dir, name, None).await
}

/// Dry-run count for `reembed` (§3.5): versions, live records that
/// would be re-embedded, and their chunk count — without creating
/// staging tables or writing anything.
pub async fn reembed_dry_run(state: &AppState, name: &BrainName) -> Result<ReembedReport, String> {
    let dir = state.home.brain_dir(name);
    let host = state.embedder.id().clone();
    dry_run_count(
        &dir,
        name,
        Some(format!("{}@{} dim {}", host.model, host.revision, host.dim)),
    )
    .await
}

async fn dry_run_count(
    dir: &Path,
    name: &BrainName,
    to_model: Option<String>,
) -> Result<ReembedReport, String> {
    let dir = dir.to_path_buf();
    // Mid-swap brains refuse (index_at/export_at class): reading
    // half-swapped tables — or creating fresh ones at the live
    // path — would lose the moved-aside live tables.
    if dir.join(REEMBED_OLD).exists() {
        return Err(format!(
            "{name}: an interrupted `braind reembed` left {REEMBED_OLD} — run `braind reembed {name}` (daemon stopped) to finish it"
        ));
    }
    // Read-only open (export-path class): `Partition::open` would
    // migrate a behind-version partition in place — a dry run must
    // refuse it instead, never write.
    let partition = Partition::open_readonly(&dir).map_err(|e| format!("{name}: {e}"))?;
    let manifest = partition.manifest().map_err(|e| e.to_string())?;
    // No Lance store yet: count zero, never let lancedb::connect
    // create knowledge.lance/ as a dry-run side effect.
    let records = if partition.lance_dir().exists() {
        scan_all_records(&partition.lance_dir())
            .await
            .map_err(|e| format!("{name}: reading records: {e}"))?
    } else {
        Vec::new()
    };
    let mut current: HashMap<&str, &brain_store::RecordRow> = HashMap::new();
    for r in &records {
        match current.get(r.entity_id.as_str()) {
            Some(c) if c.rev >= r.rev => {}
            _ => {
                current.insert(&r.entity_id, r);
            }
        }
    }
    let mut live: Vec<&&brain_store::RecordRow> =
        current.values().filter(|r| !r.tombstone).collect();
    live.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let mut chunks = 0usize;
    for r in live.iter() {
        let kind =
            serde_json::from_value(serde_json::Value::String(r.kind.clone())).map_err(|_| {
                format!(
                    "{name}: version {} has unknown kind {:?}",
                    r.version_id, r.kind
                )
            })?;
        // Pure counting via the shared chunking branch; no embedder.
        chunks += chunk_body(&r.body, kind).len();
    }
    let projections = partition
        .ledger()
        .projection_texts()
        .map_err(|e| e.to_string())?
        .len()
        + partition
            .collections()
            .projection_texts()
            .map_err(|e| e.to_string())?
            .len();
    Ok(ReembedReport {
        brain: name.to_string(),
        from_model: format!(
            "{}@{} dim {}",
            manifest.model, manifest.model_revision, manifest.model_dim
        ),
        to_model: to_model.unwrap_or_else(|| {
            format!(
                "{}@{} dim {}",
                manifest.model, manifest.model_revision, manifest.model_dim
            )
        }),
        versions: records.len(),
        embedded: live.len(),
        chunks,
        projections,
        chunks_without_matrix: 0,
        projections_without_matrix: 0,
        resumed: None,
    })
}

/// The chunk side of one rebuild: records are embedded in groups and their
/// rows committed in groups, so neither the encoders nor Lance are driven
/// one record at a time.
struct Rebuild<'a> {
    state: &'a AppState,
    knowledge: &'a Knowledge,
    /// Records waiting for an encoder pass.
    queued: Vec<(&'a RecordRow, Vec<Chunk>)>,
    queued_chunks: usize,
    /// Rows waiting for a commit.
    rows: Vec<ChunkRow>,
    embedded: usize,
    chunks: usize,
    without_matrix: usize,
    matrix_error: Option<EmbedError>,
    /// Entities with a chunk that could not be embedded.
    unembedded: Vec<String>,
}

impl<'a> Rebuild<'a> {
    fn new(state: &'a AppState, knowledge: &'a Knowledge) -> Self {
        Rebuild {
            state,
            knowledge,
            queued: Vec::new(),
            queued_chunks: 0,
            rows: Vec::new(),
            embedded: 0,
            chunks: 0,
            without_matrix: 0,
            matrix_error: None,
            unembedded: Vec::new(),
        }
    }

    async fn add(&mut self, record: &'a RecordRow, pieces: Vec<Chunk>) -> Result<(), String> {
        self.queued_chunks += pieces.len();
        self.queued.push((record, pieces));
        if self.queued_chunks >= EMBED_BATCH {
            self.embed().await;
        }
        if self.rows.len() >= BATCH {
            self.commit().await?;
        }
        Ok(())
    }

    async fn embed(&mut self) {
        self.queued_chunks = 0;
        let (records, pieces): (Vec<_>, Vec<_>) = self
            .queued
            .drain(..)
            .map(|(r, pieces)| (r, (r.title.as_str(), pieces)))
            .unzip();
        let embedded = embed_pieces(self.state, pieces).await;
        for (record, new) in records.into_iter().zip(embedded) {
            // The write path tolerates a failed embedding (the chunk lands
            // without a vector, §5); a rebuild must not — swapping in a
            // chunk search can never find would silently discard a working
            // index.
            if new.unembedded() > 0 {
                self.unembedded.push(record.entity_id.clone());
                continue;
            }
            let mut rows = build_chunk_rows(record, new.chunks);
            denormalize(record, &mut rows);
            self.without_matrix += rows.iter().filter(|c| c.colbert.is_none()).count();
            self.matrix_error = self.matrix_error.take().or(new.colbert_error);
            self.chunks += rows.len();
            self.embedded += 1;
            self.rows.append(&mut rows);
        }
    }

    async fn commit(&mut self) -> Result<(), String> {
        self.knowledge
            .append_chunks(&self.rows)
            .await
            .map_err(|e| e.to_string())?;
        self.rows.clear();
        Ok(())
    }

    /// Embed and commit whatever is still waiting.
    async fn finish(&mut self) -> Result<(), String> {
        if !self.queued.is_empty() {
            self.embed().await;
        }
        self.commit().await
    }
}

/// [`reembed_with`] the default options: every vector and matrix, or nothing.
pub async fn reembed(state: &AppState, name: &BrainName) -> Result<ReembedReport, String> {
    reembed_with(state, name, ReembedOptions::default()).await
}

/// Rebuild `name` under the model `state` serves. Standalone: the caller
/// holds the home's lock (the daemon is down), so nothing else has the
/// partition open.
pub async fn reembed_with(
    state: &AppState,
    name: &BrainName,
    options: ReembedOptions,
) -> Result<ReembedReport, String> {
    let dir = state.home.brain_dir(name);
    let resumed = resume(&dir)?;
    let partition = Partition::open(&dir).map_err(|e| format!("{name}: {e}"))?;
    let manifest = partition.manifest().map_err(|e| e.to_string())?;
    let host = state.embedder.id().clone();
    let records = scan_all_records(&partition.lance_dir())
        .await
        .map_err(|e| format!("{name}: reading records: {e}"))?;

    let staging = dir.join(REEMBED_NEW);
    rm_dir(&staging)?;
    let knowledge = Knowledge::open_or_create(&staging, host.dim)
        .await
        .map_err(|e| e.to_string())?;
    for batch in records.chunks(BATCH) {
        knowledge
            .append_records(batch)
            .await
            .map_err(|e| e.to_string())?;
    }
    // The current version of every entity: max rev wins (§3).
    let mut current: HashMap<&str, &brain_store::RecordRow> = HashMap::new();
    for r in &records {
        match current.get(r.entity_id.as_str()) {
            Some(c) if c.rev >= r.rev => {}
            _ => {
                current.insert(&r.entity_id, r);
            }
        }
    }
    let mut live: Vec<&brain_store::RecordRow> =
        current.values().copied().filter(|r| !r.tombstone).collect();
    live.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let mut rebuild = Rebuild::new(state, &knowledge);
    for r in live {
        let kind =
            serde_json::from_value(serde_json::Value::String(r.kind.clone())).map_err(|_| {
                format!(
                    "{name}: version {} has unknown kind {:?}",
                    r.version_id, r.kind
                )
            })?;
        rebuild.add(r, chunk_body(&r.body, kind)).await?;
    }
    rebuild.finish().await?;
    let Rebuild {
        embedded,
        chunks: chunk_count,
        without_matrix,
        matrix_error,
        unembedded,
        ..
    } = rebuild;
    if !unembedded.is_empty() {
        drop(knowledge);
        rm_dir(&staging)?;
        return Err(format!(
            "{name}: {} records could not be embedded (e.g. {}); the live tables are untouched — check the encoder and rerun",
            unembedded.len(),
            unembedded[0]
        ));
    }
    // Row projections: the exact plane is authoritative, so the reconcile
    // rebuilds every one of them from the rows.
    let projections = state
        .projector
        .reconcile(&partition, &knowledge)
        .await
        .map_err(|e| e.to_string())?;
    if projections.failed > 0 {
        drop(knowledge);
        rm_dir(&staging)?;
        return Err(format!(
            "{name}: {} row projections could not be embedded; the live tables are untouched",
            projections.failed
        ));
    }
    let projections_without_matrix = knowledge
        .state_index()
        .count_rows(Some("colbert IS NULL".into()))
        .await
        .map_err(|e| e.to_string())?;
    if !options.allow_missing_matrices && without_matrix + projections_without_matrix > 0 {
        drop(knowledge);
        rm_dir(&staging)?;
        return Err(format!(
            "{name}: {without_matrix} of {chunk_count} rebuilt chunks and {projections_without_matrix} of {} row projections have no ColBERT matrix{}; the live tables are untouched — check the encoder and rerun, or pass --allow-missing-matrices to rebuild without them",
            projections.changed,
            matrix_error.map_or_else(String::new, |e| format!(" ({e})"))
        ));
    }
    drop(knowledge);

    // The swap.
    let live_dir = partition.lance_dir();
    let old = dir.join(REEMBED_OLD);
    if live_dir.exists() {
        mv(&live_dir, &old)?;
    }
    mv(&staging, &live_dir)?;
    partition
        .set_model_pin(&host.model, &host.revision, host.dim)
        .map_err(|e| e.to_string())?;
    partition
        .set_knowledge_format(KNOWLEDGE_FORMAT)
        .map_err(|e| e.to_string())?;
    // M4: the rebuilt vectors were composed by `embed_chunks` under
    // this process's embed-text mode — stamp that format beside the
    // model pin so the next open can verify it.
    partition
        .set_embed_text_format(brain_embed::current_embed_text_format())
        .map_err(|e| e.to_string())?;
    rm_dir(&old)?;
    // The derived indexes follow the new records table.
    let knowledge = Knowledge::open_or_create(&live_dir, host.dim)
        .await
        .map_err(|e| e.to_string())?;
    heal(&partition, &knowledge)
        .await
        .map_err(|e| e.to_string())?;
    Ok(ReembedReport {
        brain: name.to_string(),
        from_model: format!(
            "{}@{} dim {}",
            manifest.model, manifest.model_revision, manifest.model_dim
        ),
        to_model: format!("{}@{} dim {}", host.model, host.revision, host.dim),
        versions: records.len(),
        embedded,
        chunks: chunk_count,
        projections: projections.changed,
        chunks_without_matrix: without_matrix,
        projections_without_matrix,
        resumed,
    })
}
