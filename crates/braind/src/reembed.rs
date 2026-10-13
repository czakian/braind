//! `braind reembed <brain>` (DESIGN-v1 §5, §12): rebuild a partition's
//! semantic plane under the host's model — the model-migration path, and
//! the repair for a stale knowledge format. Nothing authoritative is lost:
//! every record version is carried over verbatim (ids, revs, times), the
//! current versions are re-chunked and re-embedded, the row projections
//! are rebuilt from the exact plane, and the derived indexes from the
//! records.
//!
//! The rebuild happens beside the live tables and swaps in by renames:
//! (1) build `knowledge.lance.reembed-new`; (2) move the live tables to
//! `knowledge.lance.reembed-old`; (3) move the new ones into place;
//! (4) drop the old. Every interrupted state is resumable by running the
//! command again, and the daemon refuses to open a partition caught
//! between (2) and (3).

use std::collections::HashMap;
use std::path::Path;

use brain_core::BrainName;
use brain_store::knowledge::{denormalize, scan_all_records, KNOWLEDGE_FORMAT};
use brain_store::{heal, Knowledge, Partition};
use serde::Serialize;

use crate::state::AppState;
use crate::tools::{build_chunk_rows, embed_chunks};

/// The live tables during a swap.
pub const REEMBED_OLD: &str = "knowledge.lance.reembed-old";
/// The tables being built.
pub const REEMBED_NEW: &str = "knowledge.lance.reembed-new";
/// Versions appended per Lance commit.
const BATCH: usize = 512;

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
    /// An interrupted earlier run this one finished or rolled back first.
    pub resumed: Option<&'static str>,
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

/// Rebuild `name` under the model `state` serves. Standalone: the caller
/// holds the home's lock (the daemon is down), so nothing else has the
/// partition open.
pub async fn reembed(state: &AppState, name: &BrainName) -> Result<ReembedReport, String> {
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
    let (mut embedded, mut chunk_count, mut unembedded) = (0usize, 0usize, Vec::new());
    let mut live: Vec<&&brain_store::RecordRow> =
        current.values().filter(|r| !r.tombstone).collect();
    live.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    for r in live {
        let kind =
            serde_json::from_value(serde_json::Value::String(r.kind.clone())).map_err(|_| {
                format!(
                    "{name}: version {} has unknown kind {:?}",
                    r.version_id, r.kind
                )
            })?;
        let pieces = embed_chunks(state, &r.title, &r.body, kind)
            .await
            .map_err(|e| e.to_string())?;
        let mut rows = build_chunk_rows(r, pieces);
        // The write path tolerates a failed embedding (the chunk lands
        // without a vector, §5); a rebuild must not — swapping in a chunk
        // search can never find would silently discard a working index.
        if rows.iter().any(|c| c.dense.is_none()) {
            unembedded.push(r.entity_id.clone());
            continue;
        }
        denormalize(r, &mut rows);
        chunk_count += rows.len();
        embedded += 1;
        knowledge
            .append_chunks(&rows)
            .await
            .map_err(|e| e.to_string())?;
    }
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
        resumed,
    })
}
