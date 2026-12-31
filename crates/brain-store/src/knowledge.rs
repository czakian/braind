//! The semantic plane of one partition: `knowledge.lance/` (DESIGN-v1 §5)
//! and the ordered write pipeline over it (§8).
//!
//! `records` is append-only history — the truth. `chunks` is a searchable
//! index of CURRENT versions only (revision writes delete the shadowed
//! version's rows). `state_index` holds ledger-row projections (P4).
//!
//! Timestamps are RFC3339 UTC with fixed-width microseconds, so
//! lexicographic string comparison equals chronological comparison and
//! window predicates push down as plain string comparisons.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use futures::TryStreamExt;
use lancedb::arrow::arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, FixedSizeListBuilder, Float32Builder, Int32Builder,
    Int64Builder, ListBuilder, StringBuilder,
};
use lancedb::arrow::arrow_array::{
    Array, BooleanArray, FixedSizeListArray, Float32Array, Int64Array, ListArray, RecordBatch,
    RecordBatchIterator, StringArray,
};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use lancedb::Table;

use crate::error::{Result, StoreError};
use crate::partition::{Edge, Partition, VersionMeta};
use brain_core::BrainName;

mod maintenance;
mod write_lookup;

pub use maintenance::{
    compact_if_fragmented, hard_forget, maintain, maintain_at, Footprint, HardForget,
    MaintenanceReport, TableFootprint, MAINTENANCE_FRAGMENT_THRESHOLD,
};

/// Knowledge format (stamped in the manifest): bump whenever the pushdown
/// denorm changes shape (v2 = ancestor-expanded topics) or the meaning of
/// what records store changes (v4 = `record` evidence and link targets
/// persisted under CANONICAL brain names, §2; v5 = the `query` column a
/// `view` record carries, §8.3). The migration path for a stale format is
/// `braind reembed` — the rebuilder that owns an encoder — never an
/// in-place rewrite that could lose vectors on a crash.
pub const KNOWLEDGE_FORMAT: i32 = 5;

/// One record version, as stored in `records` (DESIGN-v1 §5).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordRow {
    pub entity_id: String,
    pub version_id: String,
    /// Assigned by [`publish`] from the authoritative records table.
    pub rev: i64,
    pub created_at: String,
    pub kind: String,
    pub tier: String,
    pub title: String,
    pub body: String,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub confidence: f32,
    pub needs_evidence: bool,
    /// JSON array, v0 shape.
    pub evidence: String,
    /// (rel, to_ref) edges; serialized as JSON in the column.
    pub links: Vec<(String, String)>,
    /// JSON: host, session, actor.
    pub origin: String,
    pub tombstone: bool,
    pub reason: Option<String>,
    /// A `view` record's query (§8.3): a JSON [`brain_core::ViewQuery`]
    /// whose brain is persisted canonically. `None` for every other kind.
    pub query: Option<String>,
}

impl RecordRow {
    /// The tombstone a hard forget leaves: identity, kind, tier, reason and
    /// timestamps, and nothing the record said. Its origin is flagged so
    /// read paths can tell it from a soft tombstone.
    fn forgotten(mut self) -> RecordRow {
        let mut origin: serde_json::Value = serde_json::from_str(&self.origin).unwrap_or_default();
        if !origin.is_object() {
            origin = serde_json::json!({});
        }
        origin[FORGOTTEN] = true.into();
        self.origin = origin.to_string();
        self.tombstone = true;
        self.title.clear();
        self.body.clear();
        self.topics.clear();
        self.tags.clear();
        self.links.clear();
        self.evidence = "[]".into();
        self.confidence = 0.0;
        self.needs_evidence = false;
        self.query = None;
        self
    }

    /// Whether this version is a hard forget's tombstone: the entity has no
    /// content to show, at any point in time.
    pub fn is_forgotten(&self) -> bool {
        self.tombstone
            && serde_json::from_str::<serde_json::Value>(&self.origin)
                .is_ok_and(|o| o[FORGOTTEN] == true)
    }

    pub fn version_meta(&self) -> VersionMeta {
        VersionMeta {
            entity_id: self.entity_id.clone(),
            version_id: self.version_id.clone(),
            rev: self.rev,
            tombstone: self.tombstone,
            links: index_edges(&self.links, &self.evidence),
            topics: self.topics.clone(),
        }
    }
}

/// The origin flag of a hard forget's tombstone.
const FORGOTTEN: &str = "forgotten";

/// The rel under which a `record` evidence citation enters the link index.
pub const CITES: &str = "cites";

/// Derived-index format (stamped in the manifest): bump whenever
/// [`index_edges`] or any other derivation of shadow / link_index /
/// topic_index from a version changes. The indexes are rebuildable, so a
/// stale stamp is not refused — [`heal`] rebuilds them from the records
/// (v2 = `cites` edges, links keyed by record; v3 = the cited chunk span).
pub const INDEX_FORMAT: i32 = 3;

/// The link-index key for a pointer: a chunk pointer indexes against its
/// RECORD, since backlinks are looked up by record, carrying the cited
/// span; a row against the row.
fn edge_target(rel: &str, p: brain_core::Pointer) -> Edge {
    let span = match &p {
        brain_core::Pointer::Chunk { range, .. } => Some((range.start, range.end)),
        _ => None,
    };
    Edge {
        rel: rel.to_string(),
        to_ref: p.as_record().unwrap_or(p).to_string(),
        span,
    }
}

/// Every edge a version contributes to the link index: its explicit links
/// plus one `cites` edge per `record` evidence citation (§8.5 ascent — a
/// snippet's backlinks show the summaries grounded in it). Both are keyed
/// by [`edge_target`]; a link target that is not a pointer is kept
/// verbatim. Malformed evidence contributes nothing (write paths refuse it
/// before it is stored).
pub fn index_edges(links: &[(String, String)], evidence_json: &str) -> Vec<Edge> {
    let mut edges: Vec<Edge> = Vec::new();
    let mut push = |edge: Edge| {
        if !edges.contains(&edge) {
            edges.push(edge);
        }
    };
    for (rel, to_ref) in links {
        push(match brain_core::Pointer::parse(to_ref) {
            Ok(p) => edge_target(rel, p),
            Err(_) => Edge::new(rel.clone(), to_ref.clone()),
        });
    }
    match serde_json::from_str::<Vec<brain_core::record::Evidence>>(evidence_json) {
        Ok(evidence) => {
            for e in evidence {
                if e.etype != brain_core::record::EvidenceType::Record {
                    continue;
                }
                match brain_core::Pointer::parse(&e.reference) {
                    Ok(p) => push(edge_target(CITES, p)),
                    Err(err) => tracing::warn!(
                        reference = %e.reference,
                        error = %err,
                        "skipping unparseable record citation pointer in link_index"
                    ),
                }
            }
        }
        Err(err) => tracing::warn!(
            error = %err,
            "skipping malformed evidence JSON while building link_index edges"
        ),
    }
    edges
}

/// One embedded chunk of a current version, as stored in `chunks`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkRow {
    pub version_id: String,
    pub entity_id: String,
    pub chunk_index: i32,
    pub breadcrumb: String,
    pub text: String,
    /// `None` = embedding failed for this text (isolation semantics §5):
    /// the chunk row exists but never matches stage-1 search.
    pub dense: Option<Vec<f32>>,
    /// f16 little-endian row-major token matrix.
    /// f16 token matrix (brain-embed codec); `None` when no late-
    /// interaction matrix was produced — the row still finds by dense and
    /// reranks neutrally (DESIGN-v1 §9: the matrix is optional per source).
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
    pub created_at: String,
    pub tier: String,
    pub kind: String,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub confidence: f32,
}

/// A ledger-row projection into the vector space (§6): only the STABLE
/// description is embedded; volatile fields live in SQL and are read at
/// assembly time.
#[derive(Debug, Clone, PartialEq)]
pub struct StateRow {
    /// `items:<id>` back-reference — the row answers.
    pub row_ref: String,
    pub text: String,
    pub dense: Option<Vec<f32>>,
    /// f16 token matrix (brain-embed codec); `None` when no late-
    /// interaction matrix was produced — the row still finds by dense and
    /// reranks neutrally (DESIGN-v1 §9: the matrix is optional per source).
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
    pub description_hash: String,
    pub embedded_at: String,
}

/// One chunk's text and position — the positional index (§8.5).
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkText {
    pub chunk_index: i32,
    pub breadcrumb: String,
    pub text: String,
}

/// One stored chunk with its dense vector, without the matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkVector {
    pub version_id: String,
    pub chunk_index: i32,
    pub breadcrumb: String,
    pub text: String,
    pub dense: Option<Vec<f32>>,
}

/// A chunk row stored without a dense vector, as the repair reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct UnembeddedChunk {
    pub version_id: String,
    pub chunk_index: i32,
    pub breadcrumb: String,
    pub text: String,
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
}

/// One state-index search hit.
#[derive(Debug, Clone)]
pub struct StateHit {
    pub row_ref: String,
    pub text: String,
    /// f16 token matrix (brain-embed codec); `None` when no late-
    /// interaction matrix was produced — the row still finds by dense and
    /// reranks neutrally (DESIGN-v1 §9: the matrix is optional per source).
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
    pub description_hash: String,
    pub embedded_at: String,
    pub distance: f32,
}

/// RFC3339 UTC with fixed-width microseconds — the canonical timestamp
/// format for Lance columns (lexicographic == chronological).
pub fn now_ts() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn list_field(name: &str) -> Field {
    Field::new_list(name, Field::new("item", DataType::Utf8, true), false)
}

fn dense_field(dim: usize) -> Field {
    Field::new(
        "dense",
        DataType::FixedSizeList(
            Arc::new(Field::new("item", DataType::Float32, true)),
            dim as i32,
        ),
        true,
    )
}

fn records_schema() -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("entity_id", DataType::Utf8, false),
        Field::new("version_id", DataType::Utf8, false),
        Field::new("rev", DataType::Int64, false),
        Field::new("created_at", DataType::Utf8, false),
        Field::new("kind", DataType::Utf8, false),
        Field::new("tier", DataType::Utf8, false),
        Field::new("title", DataType::Utf8, false),
        Field::new("body", DataType::Utf8, false),
        list_field("topics"),
        list_field("tags"),
        Field::new("confidence", DataType::Float32, false),
        Field::new("needs_evidence", DataType::Boolean, false),
        Field::new("evidence", DataType::Utf8, false),
        Field::new("links", DataType::Utf8, false),
        Field::new("origin", DataType::Utf8, false),
        Field::new("tombstone", DataType::Boolean, false),
        Field::new("reason", DataType::Utf8, true),
        Field::new("query", DataType::Utf8, true),
    ]))
}

fn chunks_schema(dim: usize) -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("version_id", DataType::Utf8, false),
        Field::new("entity_id", DataType::Utf8, false),
        Field::new("chunk_index", DataType::Int32, false),
        Field::new("breadcrumb", DataType::Utf8, false),
        Field::new("text", DataType::Utf8, false),
        dense_field(dim),
        Field::new("colbert", DataType::Binary, true),
        Field::new("colbert_tokens", DataType::Int32, false),
        Field::new("created_at", DataType::Utf8, false),
        Field::new("tier", DataType::Utf8, false),
        Field::new("kind", DataType::Utf8, false),
        list_field("topics"),
        list_field("tags"),
        Field::new("confidence", DataType::Float32, false),
    ]))
}

fn state_index_schema(dim: usize) -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("row_ref", DataType::Utf8, false),
        Field::new("text", DataType::Utf8, false),
        dense_field(dim),
        Field::new("colbert", DataType::Binary, true),
        Field::new("colbert_tokens", DataType::Int32, false),
        Field::new("description_hash", DataType::Utf8, false),
        Field::new("embedded_at", DataType::Utf8, false),
    ]))
}

/// Ids ride inside SQL predicates, so only the ULID charset (plus - and _)
/// is accepted — anything else is refused, never escaped.
fn safe_id(id: &str) -> Result<&str> {
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(id)
    } else {
        Err(StoreError::InvalidId(id.to_string()))
    }
}

fn arrow_err(e: impl std::fmt::Display) -> StoreError {
    StoreError::Arrow(e.to_string())
}

/// Escape a free-form string for a single-quoted SQL literal: quote
/// doubling, with NUL refused (it cannot survive the C string boundary).
fn escape_literal(s: &str) -> Result<String> {
    if s.contains('\0') {
        return Err(StoreError::InvalidId(s.to_string()));
    }
    Ok(s.replace('\'', "''"))
}

/// Ancestor-expand taxonomy paths so exact `array_has` matches subtrees:
/// `rust/async/channels` -> [rust, rust/async, rust/async/channels].
fn expand_topics(topics: &[String]) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    for t in topics {
        let mut prefix = String::new();
        for seg in t.split('/').filter(|s| !s.is_empty()) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(seg);
            out.insert(prefix.clone());
        }
    }
    out.into_iter().collect()
}

fn list_strings(arr: &ListArray, i: usize) -> Result<Vec<String>> {
    let v = arr.value(i);
    let s = v
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| StoreError::Arrow("list item column is not Utf8".into()))?;
    Ok((0..s.len()).map(|j| s.value(j).to_string()).collect())
}

fn records_batch(rows: &[RecordRow]) -> Result<RecordBatch> {
    let mut entity_id = StringBuilder::new();
    let mut version_id = StringBuilder::new();
    let mut rev = Int64Builder::new();
    let mut created_at = StringBuilder::new();
    let mut kind = StringBuilder::new();
    let mut tier = StringBuilder::new();
    let mut title = StringBuilder::new();
    let mut body = StringBuilder::new();
    let mut topics = ListBuilder::new(StringBuilder::new());
    let mut tags = ListBuilder::new(StringBuilder::new());
    let mut confidence = Float32Builder::new();
    let mut needs_evidence = BooleanBuilder::new();
    let mut evidence = StringBuilder::new();
    let mut links = StringBuilder::new();
    let mut origin = StringBuilder::new();
    let mut tombstone = BooleanBuilder::new();
    let mut reason = StringBuilder::new();
    let mut query = StringBuilder::new();

    for r in rows {
        entity_id.append_value(&r.entity_id);
        version_id.append_value(&r.version_id);
        rev.append_value(r.rev);
        created_at.append_value(&r.created_at);
        kind.append_value(&r.kind);
        tier.append_value(&r.tier);
        title.append_value(&r.title);
        body.append_value(&r.body);
        for t in &r.topics {
            topics.values().append_value(t);
        }
        topics.append(true);
        for t in &r.tags {
            tags.values().append_value(t);
        }
        tags.append(true);
        confidence.append_value(r.confidence);
        needs_evidence.append_value(r.needs_evidence);
        evidence.append_value(&r.evidence);
        links.append_value(serde_json::to_string(&r.links).map_err(arrow_err)?);
        origin.append_value(&r.origin);
        tombstone.append_value(r.tombstone);
        reason.append_option(r.reason.as_deref());
        query.append_option(r.query.as_deref());
    }

    RecordBatch::try_new(
        records_schema(),
        vec![
            Arc::new(entity_id.finish()),
            Arc::new(version_id.finish()),
            Arc::new(rev.finish()),
            Arc::new(created_at.finish()),
            Arc::new(kind.finish()),
            Arc::new(tier.finish()),
            Arc::new(title.finish()),
            Arc::new(body.finish()),
            Arc::new(topics.finish()),
            Arc::new(tags.finish()),
            Arc::new(confidence.finish()),
            Arc::new(needs_evidence.finish()),
            Arc::new(evidence.finish()),
            Arc::new(links.finish()),
            Arc::new(origin.finish()),
            Arc::new(tombstone.finish()),
            Arc::new(reason.finish()),
            Arc::new(query.finish()),
        ],
    )
    .map_err(arrow_err)
}

fn chunks_batch(rows: &[ChunkRow], dim: usize) -> Result<RecordBatch> {
    let mut version_id = StringBuilder::new();
    let mut entity_id = StringBuilder::new();
    let mut chunk_index = Int32Builder::new();
    let mut breadcrumb = StringBuilder::new();
    let mut text = StringBuilder::new();
    let mut dense = FixedSizeListBuilder::new(Float32Builder::new(), dim as i32);
    let mut colbert = BinaryBuilder::new();
    let mut colbert_tokens = Int32Builder::new();
    let mut created_at = StringBuilder::new();
    let mut tier = StringBuilder::new();
    let mut kind = StringBuilder::new();
    let mut topics = ListBuilder::new(StringBuilder::new());
    let mut tags = ListBuilder::new(StringBuilder::new());
    let mut confidence = Float32Builder::new();

    for c in rows {
        version_id.append_value(&c.version_id);
        entity_id.append_value(&c.entity_id);
        chunk_index.append_value(c.chunk_index);
        breadcrumb.append_value(&c.breadcrumb);
        text.append_value(&c.text);
        match &c.dense {
            Some(v) => {
                if v.len() != dim {
                    return Err(StoreError::Arrow(format!(
                        "dense vector has {} dims, partition model is {dim}",
                        v.len()
                    )));
                }
                dense.values().append_slice(v);
                dense.append(true);
            }
            None => {
                dense.values().append_nulls(dim);
                dense.append(false);
            }
        }
        colbert.append_option(c.colbert.as_deref());
        colbert_tokens.append_value(c.colbert_tokens);
        created_at.append_value(&c.created_at);
        tier.append_value(&c.tier);
        kind.append_value(&c.kind);
        for t in &c.topics {
            topics.values().append_value(t);
        }
        topics.append(true);
        for t in &c.tags {
            tags.values().append_value(t);
        }
        tags.append(true);
        confidence.append_value(c.confidence);
    }

    RecordBatch::try_new(
        chunks_schema(dim),
        vec![
            Arc::new(version_id.finish()),
            Arc::new(entity_id.finish()),
            Arc::new(chunk_index.finish()),
            Arc::new(breadcrumb.finish()),
            Arc::new(text.finish()),
            Arc::new(dense.finish()),
            Arc::new(colbert.finish()),
            Arc::new(colbert_tokens.finish()),
            Arc::new(created_at.finish()),
            Arc::new(tier.finish()),
            Arc::new(kind.finish()),
            Arc::new(topics.finish()),
            Arc::new(tags.finish()),
            Arc::new(confidence.finish()),
        ],
    )
    .map_err(arrow_err)
}

fn state_batch(rows: &[StateRow], dim: usize) -> Result<RecordBatch> {
    let mut row_ref = StringBuilder::new();
    let mut text = StringBuilder::new();
    let mut dense = FixedSizeListBuilder::new(Float32Builder::new(), dim as i32);
    let mut colbert = BinaryBuilder::new();
    let mut colbert_tokens = Int32Builder::new();
    let mut hash = StringBuilder::new();
    let mut embedded_at = StringBuilder::new();
    for r in rows {
        row_ref.append_value(&r.row_ref);
        text.append_value(&r.text);
        match &r.dense {
            Some(v) => {
                if v.len() != dim {
                    return Err(StoreError::Arrow(format!(
                        "state dense vector has {} dims, partition model is {dim}",
                        v.len()
                    )));
                }
                dense.values().append_slice(v);
                dense.append(true);
            }
            None => {
                dense.values().append_nulls(dim);
                dense.append(false);
            }
        }
        colbert.append_option(r.colbert.as_deref());
        colbert_tokens.append_value(r.colbert_tokens);
        hash.append_value(&r.description_hash);
        embedded_at.append_value(&r.embedded_at);
    }
    RecordBatch::try_new(
        state_index_schema(dim),
        vec![
            Arc::new(row_ref.finish()),
            Arc::new(text.finish()),
            Arc::new(dense.finish()),
            Arc::new(colbert.finish()),
            Arc::new(colbert_tokens.finish()),
            Arc::new(hash.finish()),
            Arc::new(embedded_at.finish()),
        ],
    )
    .map_err(arrow_err)
}

fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref::<T>())
        .ok_or_else(|| StoreError::Arrow(format!("missing or mistyped column {name:?}")))
}

/// A projection back-reference is `<collection>:<key>` — the within-brain
/// part of a row pointer (`Pointer::row_ref`).
pub fn valid_row_ref(s: &str) -> bool {
    match s.split_once(':') {
        Some((collection, key)) => {
            brain_core::name::valid_segment(collection) && crate::collections::valid_key(key)
        }
        None => false,
    }
}

/// An existing table must have the shape this build writes: every
/// `colbert` column nullable (the matrix is optional per source, §9) and
/// every column this build names present. A table created before a
/// change would refuse writes at the worst moment — refuse at OPEN
/// instead (pre-launch: no migration; recreate).
async fn check_table_shape(table: &Table, path: &Path, required: &[&str]) -> Result<()> {
    check_columns(table, path, required).await?;
    let schema = table.schema().await?;
    let behind = |detail: String| StoreError::KnowledgeSchemaBehind {
        path: path.display().to_string(),
        detail,
    };
    match schema.field_with_name("colbert") {
        Ok(f) if f.is_nullable() => Ok(()),
        Ok(_) => Err(behind(format!("{}.colbert is non-nullable", table.name()))),
        Err(_) => Err(behind(format!("{} has no colbert column", table.name()))),
    }
}

/// Every column this build names must exist: a table that predates one
/// would refuse its first write — refuse at OPEN instead.
async fn check_columns(table: &Table, path: &Path, required: &[&str]) -> Result<()> {
    let schema = table.schema().await?;
    for col in required {
        if schema.field_with_name(col).is_err() {
            return Err(StoreError::KnowledgeSchemaBehind {
                path: path.display().to_string(),
                detail: format!("{} has no {col} column", table.name()),
            });
        }
    }
    Ok(())
}

/// The open semantic plane of one partition: shared Lance table handles.
pub struct Knowledge {
    records: Table,
    chunks: Table,
    state_index: Table,
    dim: usize,
    write_lookup: Arc<tokio::sync::Mutex<write_lookup::Lookup>>,
    /// Reads hold this shared; maintenance holds it exclusive while it
    /// deletes files, so no scan loses a file under it.
    files: Arc<tokio::sync::RwLock<()>>,
    /// Held by a write sequence for as long as its task runs, which can
    /// outlast the request that started it.
    writing: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for Knowledge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Knowledge").field("dim", &self.dim).finish()
    }
}

impl Knowledge {
    /// Open the partition's Lance database, creating any missing tables.
    /// Idempotent; safe on both fresh and existing partitions.
    pub async fn open_or_create(lance_dir: &Path, dim: usize) -> Result<Self> {
        let uri = lance_dir.to_str().ok_or_else(|| {
            StoreError::Arrow(format!("non-UTF-8 partition path: {}", lance_dir.display()))
        })?;
        let conn = lancedb::connect(uri).execute().await?;
        let names = conn.table_names().execute().await?;
        let open = |name: &'static str, schema: Arc<Schema>| {
            let conn = conn.clone();
            let exists = names.iter().any(|n| n == name);
            async move {
                if exists {
                    conn.open_table(name).execute().await
                } else {
                    conn.create_empty_table(name, schema).execute().await
                }
            }
        };
        let records = open("records", records_schema()).await?;
        let chunks = open("chunks", chunks_schema(dim)).await?;
        let state_index = open("state_index", state_index_schema(dim)).await?;
        check_table_shape(
            &chunks,
            lance_dir,
            &["version_id", "chunk_index", "breadcrumb"],
        )
        .await?;
        check_table_shape(&state_index, lance_dir, &["row_ref", "description_hash"]).await?;
        check_columns(&records, lance_dir, &["query"]).await?;
        Ok(Knowledge {
            records,
            chunks,
            state_index,
            dim,
            write_lookup: Default::default(),
            files: Default::default(),
            writing: Default::default(),
        })
    }

    /// Another handle onto the same open tables, for a write that runs in
    /// its own task.
    fn handle(&self) -> Knowledge {
        Knowledge {
            records: self.records.clone(),
            chunks: self.chunks.clone(),
            state_index: self.state_index.clone(),
            dim: self.dim,
            write_lookup: self.write_lookup.clone(),
            files: self.files.clone(),
            writing: self.writing.clone(),
        }
    }

    /// Wait for a write sequence whose caller stopped waiting for it. The
    /// holder of the brain's write lock calls this before reading what it
    /// is about to change.
    pub async fn settled(&self) {
        drop(self.writing.lock().await);
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    pub fn state_index(&self) -> &Table {
        &self.state_index
    }

    pub fn chunks(&self) -> &Table {
        &self.chunks
    }

    /// The records-table dataset version: the freshness stamp source.
    /// `records` is the publication table, so derived indexes are aligned
    /// iff they were built against this version.
    pub async fn records_version(&self) -> Result<u64> {
        Ok(self.records.version().await?)
    }

    /// Highest revision of an entity in the AUTHORITATIVE table (§8: rev
    /// is never derived from the shadow cache). 0 if the entity is new.
    pub async fn max_rev(&self, entity_id: &str) -> Result<i64> {
        let pred = format!("entity_id = '{}'", safe_id(entity_id)?);
        let lookup = self.write_lookup.lock().await;
        if let Some(rev) = lookup.revision(self.records_version().await?, entity_id) {
            return Ok(rev);
        }
        drop(lookup);
        let _files = self.files.read().await;
        let mut stream = self
            .records
            .query()
            .only_if(pred)
            .select(Select::columns(&["rev"]))
            .execute()
            .await?;
        let mut max = 0i64;
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let revs = column::<Int64Array>(&batch, "rev")?;
            for i in 0..revs.len() {
                max = max.max(revs.value(i));
            }
        }
        Ok(max)
    }

    /// M9: every version of one entity from the authoritative records
    /// table, rev-ascending — the history the validity derivation and the
    /// `chain` follow view read. Empty for an unknown entity.
    pub async fn entity_versions(&self, entity_id: &str) -> Result<Vec<RecordRow>> {
        let pred = format!("entity_id = '{}'", safe_id(entity_id)?);
        let _files = self.files.read().await;
        let mut stream = self.records.query().only_if(pred).execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            decode_records(&batch, &mut out)?;
        }
        out.sort_by_key(|r| r.rev);
        Ok(out)
    }

    /// M9: every record version in the partition (append-only history,
    /// shadowed and tombstoned included), rev-ascending per entity.
    pub async fn scan_records(&self) -> Result<Vec<RecordRow>> {
        let _files = self.files.read().await;
        let mut stream = self.records.query().execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            decode_records(&batch, &mut out)?;
        }
        out.sort_by(|a, b| a.entity_id.cmp(&b.entity_id).then(a.rev.cmp(&b.rev)));
        Ok(out)
    }

    pub async fn append_record(&self, row: &RecordRow) -> Result<()> {
        self.append_records(std::slice::from_ref(row)).await
    }

    /// Append many versions in one Lance commit (a rebuild's bulk path;
    /// the write pipeline publishes one version at a time).
    pub async fn append_records(&self, rows: &[RecordRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let batch = records_batch(rows)?;
        let mut lookup = self.write_lookup.lock().await;
        let result = self.records.add(batch).execute().await?;
        lookup.append(result.version, rows);
        Ok(())
    }

    pub async fn append_chunks(&self, rows: &[ChunkRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let batch = chunks_batch(rows, self.dim)?;
        self.chunks.add(batch).execute().await?;
        Ok(())
    }

    pub async fn delete_version_chunks(&self, version_id: &str) -> Result<()> {
        self.chunks
            .delete(format!("version_id = '{}'", safe_id(version_id)?).as_str())
            .await?;
        Ok(())
    }

    /// Step (3) of the write path: drop every chunk of the entity except
    /// the (newly current) kept version's.
    pub async fn delete_entity_chunks_except(
        &self,
        entity_id: &str,
        keep_version: &str,
    ) -> Result<()> {
        self.chunks
            .delete(
                format!(
                    "entity_id = '{}' AND version_id != '{}'",
                    safe_id(entity_id)?,
                    safe_id(keep_version)?
                )
                .as_str(),
            )
            .await?;
        Ok(())
    }

    pub async fn chunk_count(&self, filter: Option<String>) -> Result<usize> {
        let _files = self.files.read().await;
        Ok(self.chunks.count_rows(filter).await?)
    }

    pub async fn record_count(&self) -> Result<usize> {
        let _files = self.files.read().await;
        Ok(self.records.count_rows(None).await?)
    }

    /// Every stored chunk with its dense vector: what a point-in-time search
    /// scores for the versions that are still current.
    pub async fn chunk_vectors(&self) -> Result<Vec<ChunkVector>> {
        let _files = self.files.read().await;
        let mut stream = self
            .chunks
            .query()
            .select(Select::columns(&[
                "version_id",
                "chunk_index",
                "breadcrumb",
                "text",
                "dense",
            ]))
            .execute()
            .await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let dense = column::<FixedSizeListArray>(&batch, "dense")?;
            for i in 0..batch.num_rows() {
                let vector = if dense.is_null(i) {
                    None
                } else {
                    let values = dense.value(i);
                    let values = values
                        .as_any()
                        .downcast_ref::<Float32Array>()
                        .ok_or_else(|| arrow_err("dense is not a float32 list"))?;
                    Some(values.values().to_vec())
                };
                out.push(ChunkVector {
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    dense: vector,
                });
            }
        }
        Ok(out)
    }

    /// Chunk rows whose embedding failed: stage-1 search cannot find them
    /// until they are re-embedded.
    pub async fn unembedded_chunks(&self) -> Result<Vec<UnembeddedChunk>> {
        let _files = self.files.read().await;
        let mut stream = self
            .chunks
            .query()
            .only_if("dense IS NULL")
            .select(Select::columns(&[
                "version_id",
                "chunk_index",
                "breadcrumb",
                "text",
                "colbert",
                "colbert_tokens",
            ]))
            .execute()
            .await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let colbert = column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            for i in 0..batch.num_rows() {
                out.push(UnembeddedChunk {
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: (!colbert.is_null(i)).then(|| colbert.value(i).to_vec()),
                    colbert_tokens: tokens.value(i),
                });
            }
        }
        Ok(out)
    }

    /// How many of one version's chunks stage-1 search can find.
    pub async fn searchable_chunk_count(&self, version_id: &str) -> Result<usize> {
        self.chunk_count(Some(format!(
            "version_id = '{}' AND dense IS NOT NULL",
            safe_id(version_id)?
        )))
        .await
    }

    /// Overwrite stored chunk rows in one commit, matched on (version_id,
    /// chunk_index). A row that matches nothing is dropped: its version was
    /// superseded or forgotten, and must not come back.
    pub async fn replace_chunks(&self, rows: &[ChunkRow]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let batch = chunks_batch(rows, self.dim)?;
        let schema = batch.schema();
        let mut merge = self.chunks.merge_insert(&["version_id", "chunk_index"]);
        merge.when_matched_update_all(None);
        merge
            .execute(Box::new(RecordBatchIterator::new(vec![Ok(batch)], schema)))
            .await?;
        Ok(())
    }

    /// Index-relevant fields of one version, if it was published.
    pub async fn get_version_meta(&self, version_id: &str) -> Result<Option<VersionMeta>> {
        let pred = format!("version_id = '{}'", safe_id(version_id)?);
        let mut metas = self.scan_meta_filtered(Some(pred)).await?;
        Ok(metas.pop())
    }

    /// Full scan of every version's index-relevant fields — the rebuild
    /// feed for [`Partition::rebuild_indexes`].
    pub async fn scan_version_meta(&self) -> Result<Vec<VersionMeta>> {
        self.scan_meta_filtered(None).await
    }

    async fn scan_meta_filtered(&self, pred: Option<String>) -> Result<Vec<VersionMeta>> {
        let _files = self.files.read().await;
        let mut query = self.records.query().select(Select::columns(&[
            "entity_id",
            "version_id",
            "rev",
            "tombstone",
            "links",
            "topics",
            "evidence",
        ]));
        if let Some(p) = pred {
            query = query.only_if(p);
        }
        let mut stream = query.execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let rev = column::<Int64Array>(&batch, "rev")?;
            let tomb = column::<BooleanArray>(&batch, "tombstone")?;
            let links = column::<StringArray>(&batch, "links")?;
            let topics = column::<ListArray>(&batch, "topics")?;
            let evidence = column::<StringArray>(&batch, "evidence")?;
            for i in 0..batch.num_rows() {
                let explicit: Vec<(String, String)> =
                    serde_json::from_str(links.value(i)).map_err(arrow_err)?;
                out.push(VersionMeta {
                    entity_id: entity.value(i).to_string(),
                    version_id: version.value(i).to_string(),
                    rev: rev.value(i),
                    tombstone: tomb.value(i),
                    links: index_edges(&explicit, evidence.value(i)),
                    topics: list_strings(topics, i)?,
                });
            }
        }
        Ok(out)
    }
}

/// Filters for stage-1 candidate selection, pushed down into the Lance
/// query as predicates (DESIGN-v1 §8) so obsolete or filtered rows never
/// occupy top-K slots.
#[derive(Debug, Default, Clone)]
pub struct SearchSpec {
    pub k: usize,
    /// RFC3339 floor for `learned`-tier rows; `seed` is always in scope
    /// (pinned). `None` = unbounded (or a pinned brain).
    pub window_floor: Option<String>,
    pub kind: Option<String>,
    /// A kind this search must NOT return — how two bridges share the
    /// chunks table without finding the same row twice (views, §9).
    pub exclude_kind: Option<String>,
    /// Entities a chunk search must NOT return — how a caller that already
    /// holds some records asks for the next nearest ones.
    pub exclude_entities: Vec<String>,
    /// Any-of matches over the denormalized list columns.
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub min_confidence: Option<f32>,
    /// An exact row selection (`think {where}`, §8.3): record sources find
    /// nothing (a record would violate the filter it passed); the row
    /// source searches only the rows it selects.
    pub rows: Option<crate::collections::RowQuery>,
}

/// One stage-1 candidate: a chunk row plus its query distance. Carries
/// everything MaxSim rerank and the blend need without a second fetch.
#[derive(Debug, Clone)]
pub struct ChunkHit {
    pub entity_id: String,
    pub version_id: String,
    pub chunk_index: i32,
    pub breadcrumb: String,
    pub text: String,
    /// f16 token matrix (brain-embed codec); `None` when no late-
    /// interaction matrix was produced — the row still finds by dense and
    /// reranks neutrally (DESIGN-v1 §9: the matrix is optional per source).
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
    pub created_at: String,
    pub tier: String,
    pub kind: String,
    pub confidence: f32,
    /// Cosine distance (smaller = closer).
    pub distance: f32,
}

/// A string literal for a Lance predicate: only the trusted vocabularies
/// and the fixed timestamp format may pass; quotes are refused, never
/// escaped.
fn safe_literal(s: &str) -> Result<&str> {
    let ok = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.' | ':' | '+'));
    if ok {
        Ok(s)
    } else {
        Err(StoreError::InvalidId(s.to_string()))
    }
}

fn build_predicate(spec: &SearchSpec) -> Result<Option<String>> {
    let mut clauses: Vec<String> = Vec::new();
    if let Some(floor) = &spec.window_floor {
        clauses.push(format!(
            "(tier = 'seed' OR created_at >= '{}')",
            safe_literal(floor)?
        ));
    }
    if let Some(kind) = &spec.kind {
        clauses.push(format!("kind = '{}'", safe_literal(kind)?));
    }
    if let Some(kind) = &spec.exclude_kind {
        clauses.push(format!("kind <> '{}'", safe_literal(kind)?));
    }
    if !spec.exclude_entities.is_empty() {
        let ids: Vec<String> = spec
            .exclude_entities
            .iter()
            .map(|e| Ok(format!("'{}'", escape_literal(e)?)))
            .collect::<Result<_>>()?;
        clauses.push(format!("entity_id NOT IN ({})", ids.join(", ")));
    }
    if let Some(min) = spec.min_confidence {
        if !min.is_finite() {
            return Err(StoreError::InvalidId(format!("min_confidence {min}")));
        }
        clauses.push(format!("confidence >= {min}"));
    }
    // Topics are taxonomy paths (strict charset); a parent topic matches
    // its whole subtree because publish ancestor-expands the chunk denorm.
    if !spec.topics.is_empty() {
        let alts: Vec<String> = spec
            .topics
            .iter()
            .map(|v| Ok(format!("array_has(topics, '{}')", safe_literal(v)?)))
            .collect::<Result<_>>()?;
        clauses.push(format!("({})", alts.join(" OR ")));
    }
    // Tags are FREE-FORM by contract (record.rs): escape, never gate.
    if !spec.tags.is_empty() {
        let alts: Vec<String> = spec
            .tags
            .iter()
            .map(|v| Ok(format!("array_has(tags, '{}')", escape_literal(v)?)))
            .collect::<Result<_>>()?;
        clauses.push(format!("({})", alts.join(" OR ")));
    }
    Ok(if clauses.is_empty() {
        None
    } else {
        Some(clauses.join(" AND "))
    })
}

/// M8 ANN mode (§3.5: opt-in until the scale acceptance is met).
/// `BRAIND_ANN=on|ann|1|true` uses the IVF index when one has been
/// built; the default is the exact flat scan, which remains selectable
/// after an index exists (served by the brute-force oracle path, so an
/// index can never silently approximate an exact-mode query).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnMode {
    #[default]
    Exact,
    Ann,
}

impl AnnMode {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("on") | Some("ann") | Some("ivf") | Some("1") | Some("true") => Self::Ann,
            _ => Self::Exact,
        }
    }
    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_ANN").ok().as_deref())
    }
    pub fn enabled(self) -> bool {
        self == Self::Ann
    }
}

/// ANN probes used when an IVF index exists (M8 step 2 harness
/// measures agreement against the exact oracle at these settings).
/// No refine factor: IVF-Flat stores raw vectors, so probed partitions
/// already score exactly — a refine pass would only re-scan them.
/// Chosen from the measured sweep in `evals/results/scale-m8.json`:
/// at 50k chunks nprobes 20/50 recall 0.821/0.966 mean (below the
/// 0.98 floor), 100 recalls 0.997 mean, 200 recalls 1.000 at higher
/// latency. 100 is the smallest swept value clearing the floor on
/// mean recall.
pub const ANN_NPROBES: usize = 100;
/// IVF target partition size at index build: partitions ≈ rows/256
/// (39 at 10k, 195 at 50k), so ANN_NPROBES genuinely prunes.
pub const IVF_TARGET_PARTITION_SIZE: u32 = 256;

impl Knowledge {
    /// Whether an IVF index exists on the chunks `dense` column.
    pub async fn has_vector_index(&self) -> Result<bool> {
        Ok(self
            .chunks
            .list_indices()
            .await?
            .iter()
            .any(|i| i.columns.iter().any(|c| c == "dense")))
    }

    /// Build the IVF-Flat cosine index on chunks.dense (M8 step 1/2:
    /// verified absent before this milestone — no code created one).
    /// Idempotent; returns false when an index already exists. IVF-Flat
    /// stores raw vectors in partitions, so probed partitions score
    /// exactly; approximation is only partition pruning, measured by
    /// the agreement harness. Index files live inside the existing
    /// Lance dataset — no new stored format, old daemons ignore them.
    pub async fn build_vector_index(&self) -> Result<bool> {
        if self.has_vector_index().await? {
            return Ok(false);
        }
        let builder = lancedb::index::vector::IvfFlatIndexBuilder::default()
            .distance_type(lancedb::DistanceType::Cosine)
            .target_partition_size(IVF_TARGET_PARTITION_SIZE);
        self.chunks
            .create_index(&["dense"], lancedb::index::Index::IvfFlat(builder))
            .execute()
            .await?;
        Ok(true)
    }

    /// Drop and rebuild the dense IVF index (maintenance refresh when
    /// the row count has outgrown the partition count). Returns false
    /// when no index existed (a fresh build is then the caller's job).
    pub async fn rebuild_vector_index(&self) -> Result<bool> {
        let names: Vec<String> = self
            .chunks
            .list_indices()
            .await?
            .iter()
            .filter(|i| i.columns.iter().any(|c| c == "dense"))
            .map(|i| i.name.clone())
            .collect();
        if names.is_empty() {
            return Ok(false);
        }
        for name in &names {
            self.chunks.drop_index(name).await?;
        }
        // IVF training needs vectors; without any the flat scan serves.
        if self
            .chunks
            .count_rows(Some("dense IS NOT NULL".into()))
            .await?
            > 0
        {
            self.build_vector_index().await?;
        }
        Ok(true)
    }

    /// (indexed rows, unindexed rows, index segments) of the dense IVF
    /// index, when one exists — the scale harness records these so the
    /// ANN agreement numbers name the index they were measured on.
    pub async fn vector_index_stats(&self) -> Result<Option<(usize, usize, u32)>> {
        let Some(cfg) = self
            .chunks
            .list_indices()
            .await?
            .into_iter()
            .find(|i| i.columns.iter().any(|c| c == "dense"))
        else {
            return Ok(None);
        };
        let Some(stats) = self.chunks.index_stats(&cfg.name).await? else {
            return Ok(None);
        };
        Ok(Some((
            stats.num_indexed_rows,
            stats.num_unindexed_rows,
            stats.num_indices.unwrap_or(0),
        )))
    }

    /// Exact brute-force oracle (M8 step 2): cosine top-K computed in
    /// Rust over every predicate-matching row, independent of any IVF
    /// index. Also serves exact mode when an index exists.
    pub async fn search_chunks_bruteforce(
        &self,
        query: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<ChunkHit>> {
        if query.len() != self.dim {
            return Err(StoreError::Arrow(format!(
                "query vector has {} dims, partition model is {}",
                query.len(),
                self.dim
            )));
        }
        let _files = self.files.read().await;
        let mut q = self.chunks.query();
        if let Some(pred) = build_predicate(spec)? {
            q = q.only_if(pred);
        }
        let mut stream = q.execute().await?;
        let qnorm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let mut scored: Vec<ChunkHit> = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let colbert = column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            let created = column::<StringArray>(&batch, "created_at")?;
            let tier = column::<StringArray>(&batch, "tier")?;
            let kind = column::<StringArray>(&batch, "kind")?;
            let confidence =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "confidence")?;
            let dense = column::<FixedSizeListArray>(&batch, "dense")?;
            for i in 0..batch.num_rows() {
                if dense.is_null(i) {
                    continue;
                }
                let row = dense.value(i);
                let vals = row
                    .as_any()
                    .downcast_ref::<Float32Array>()
                    .ok_or_else(|| StoreError::Arrow("dense row is not f32".into()))?;
                let mut dot = 0.0f32;
                let mut dnorm_sq = 0.0f32;
                for (j, &qv) in query.iter().enumerate() {
                    let dv = vals.value(j);
                    dot += qv * dv;
                    dnorm_sq += dv * dv;
                }
                let denom = qnorm * dnorm_sq.sqrt();
                let sim = if denom > 0.0 && dot.is_finite() {
                    dot / denom
                } else {
                    -1.0
                };
                scored.push(ChunkHit {
                    entity_id: entity.value(i).to_string(),
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: (!colbert.is_null(i)).then(|| colbert.value(i).to_vec()),
                    colbert_tokens: tokens.value(i),
                    created_at: created.value(i).to_string(),
                    tier: tier.value(i).to_string(),
                    kind: kind.value(i).to_string(),
                    confidence: confidence.value(i),
                    distance: 1.0 - sim,
                });
            }
        }
        scored.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        scored.truncate(spec.k.max(1));
        Ok(scored)
    }

    /// Stage 1 under the process `BRAIND_ANN` mode.
    pub async fn search_chunks(&self, query: &[f32], spec: &SearchSpec) -> Result<Vec<ChunkHit>> {
        self.search_chunks_with_mode(query, spec, AnnMode::from_env())
            .await
    }

    /// Stage 1: dense cosine top-K over current-version chunks with the
    /// spec's predicates pushed down. Null-dense rows (embed failures)
    /// never match. Exact mode bypasses any IVF index through Lance's
    /// own flat scan (`bypass_vector_index`), so the exact rollback
    /// costs the same as the pre-index path; ANN mode probes
    /// `ANN_NPROBES` partitions of the existing index and falls back
    /// to the exact scan when no index has been built.
    pub async fn search_chunks_with_mode(
        &self,
        query: &[f32],
        spec: &SearchSpec,
        mode: AnnMode,
    ) -> Result<Vec<ChunkHit>> {
        self.search_chunks_probed(query, spec, mode, ANN_NPROBES)
            .await
    }

    /// Stage 1 with an explicit ANN probe count (the scale harness
    /// sweeps this to place `ANN_NPROBES` on the measured
    /// recall/latency frontier; production uses the constant).
    pub async fn search_chunks_probed(
        &self,
        query: &[f32],
        spec: &SearchSpec,
        mode: AnnMode,
        nprobes: usize,
    ) -> Result<Vec<ChunkHit>> {
        if query.len() != self.dim {
            return Err(StoreError::Arrow(format!(
                "query vector has {} dims, partition model is {}",
                query.len(),
                self.dim
            )));
        }
        let _files = self.files.read().await;
        let has_index = self.has_vector_index().await?;
        let mut q = self
            .chunks
            .query()
            .nearest_to(query)?
            .distance_type(lancedb::DistanceType::Cosine)
            .limit(spec.k.max(1));
        if has_index && mode.enabled() {
            q = q.nprobes(nprobes.max(1));
        } else if has_index {
            q = q.bypass_vector_index();
        }
        if let Some(pred) = build_predicate(spec)? {
            q = q.only_if(pred);
        }
        let mut stream = q.execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let colbert = column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            let created = column::<StringArray>(&batch, "created_at")?;
            let tier = column::<StringArray>(&batch, "tier")?;
            let kind = column::<StringArray>(&batch, "kind")?;
            let confidence =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "confidence")?;
            let distance =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "_distance")?;
            for i in 0..batch.num_rows() {
                out.push(ChunkHit {
                    entity_id: entity.value(i).to_string(),
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: (!colbert.is_null(i)).then(|| colbert.value(i).to_vec()),
                    colbert_tokens: tokens.value(i),
                    created_at: created.value(i).to_string(),
                    tier: tier.value(i).to_string(),
                    kind: kind.value(i).to_string(),
                    confidence: confidence.value(i),
                    distance: distance.value(i),
                });
            }
        }
        Ok(out)
    }

    /// M5 lexical leg: chunk metadata + text without reading dense/colbert
    /// vector payloads, plus a targeted batch loader for the winning top-k
    /// ColBERT matrices.
    pub async fn scan_chunks_lexical(&self, spec: &SearchSpec) -> Result<Vec<ChunkHit>> {
        let _files = self.files.read().await;
        let mut q = self.chunks.query().select(Select::columns(&[
            "entity_id",
            "version_id",
            "chunk_index",
            "breadcrumb",
            "text",
            "colbert_tokens",
            "created_at",
            "tier",
            "kind",
            "confidence",
        ]));
        if let Some(pred) = build_predicate(spec)? {
            q = q.only_if(pred);
        }
        let mut stream = q.execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            let created = column::<StringArray>(&batch, "created_at")?;
            let tier = column::<StringArray>(&batch, "tier")?;
            let kind = column::<StringArray>(&batch, "kind")?;
            let confidence =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "confidence")?;
            for i in 0..batch.num_rows() {
                out.push(ChunkHit {
                    entity_id: entity.value(i).to_string(),
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: None,
                    colbert_tokens: tokens.value(i),
                    created_at: created.value(i).to_string(),
                    tier: tier.value(i).to_string(),
                    kind: kind.value(i).to_string(),
                    confidence: confidence.value(i),
                    distance: 2.0,
                });
            }
        }
        Ok(out)
    }

    /// Load `colbert` blobs for a bounded set of `(version_id, chunk_index)` hits.
    pub async fn fetch_chunk_colbert(
        &self,
        keys: &[(String, i32)],
    ) -> Result<std::collections::HashMap<(String, i32), Vec<u8>>> {
        let mut out = std::collections::HashMap::new();
        if keys.is_empty() {
            return Ok(out);
        }
        let _files = self.files.read().await;
        let wanted: std::collections::HashSet<(String, i32)> = keys.iter().cloned().collect();
        let mut version_ids: Vec<&str> = keys.iter().map(|(v, _)| v.as_str()).collect();
        version_ids.sort_unstable();
        version_ids.dedup();
        for batch_ids in version_ids.chunks(100) {
            let quoted: Vec<String> = batch_ids
                .iter()
                .map(|v| Ok(format!("'{}'", safe_id(v)?)))
                .collect::<Result<_>>()?;
            let pred = format!("version_id IN ({})", quoted.join(", "));
            let mut stream = self
                .chunks
                .query()
                .only_if(pred)
                .select(Select::columns(&["version_id", "chunk_index", "colbert"]))
                .execute()
                .await?;
            while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
                let version = column::<StringArray>(&batch, "version_id")?;
                let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
                let colbert =
                    column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
                for i in 0..batch.num_rows() {
                    if colbert.is_null(i) {
                        continue;
                    }
                    let key = (version.value(i).to_string(), idx.value(i));
                    if wanted.contains(&key) {
                        out.insert(key, colbert.value(i).to_vec());
                    }
                }
            }
        }
        Ok(out)
    }

    /// M5 lexical leg: every chunk row matching `spec`'s predicates, with
    /// no dense ordering — BM25 is scored by the caller over the returned
    /// text. `distance` is set to 2.0 (worse than any cosine hit) so a
    /// lexical-only candidate never masquerades as a dense hit.
    pub async fn scan_chunks(&self, spec: &SearchSpec) -> Result<Vec<ChunkHit>> {
        let _files = self.files.read().await;
        let mut q = self.chunks.query();
        if let Some(pred) = build_predicate(spec)? {
            q = q.only_if(pred);
        }
        let mut stream = q.execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            let colbert = column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            let created = column::<StringArray>(&batch, "created_at")?;
            let tier = column::<StringArray>(&batch, "tier")?;
            let kind = column::<StringArray>(&batch, "kind")?;
            let confidence =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "confidence")?;
            for i in 0..batch.num_rows() {
                out.push(ChunkHit {
                    entity_id: entity.value(i).to_string(),
                    version_id: version.value(i).to_string(),
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: (!colbert.is_null(i)).then(|| colbert.value(i).to_vec()),
                    colbert_tokens: tokens.value(i),
                    created_at: created.value(i).to_string(),
                    tier: tier.value(i).to_string(),
                    kind: kind.value(i).to_string(),
                    confidence: confidence.value(i),
                    distance: 2.0,
                });
            }
        }
        Ok(out)
    }

    /// Replace an item's projection in `state_index` (§6): the old row is
    /// deleted whenever a description edit re-embeds — one row per item,
    /// never a history.
    pub async fn upsert_state_projection(&self, row: &StateRow) -> Result<()> {
        if !valid_row_ref(&row.row_ref) {
            return Err(StoreError::InvalidId(row.row_ref.clone()));
        }
        self.state_index
            .delete(format!("row_ref = '{}'", escape_literal(&row.row_ref)?).as_str())
            .await?;
        let batch = state_batch(std::slice::from_ref(row), self.dim)?;
        self.state_index.add(batch).execute().await?;
        Ok(())
    }

    /// How many rows the projection index holds.
    pub async fn state_count(&self) -> Result<usize> {
        let _files = self.files.read().await;
        Ok(self.state_index.count_rows(None).await?)
    }

    pub async fn delete_state_projection(&self, row_ref: &str) -> Result<()> {
        self.state_index
            .delete(format!("row_ref = '{}'", escape_literal(row_ref)?).as_str())
            .await?;
        Ok(())
    }

    /// Every projection's `(row_ref, description_hash)` — the derived
    /// side of the reconcile: a projection whose hash differs from the
    /// live row's description (or has no row) is stale and gets rebuilt.
    pub async fn state_projections(&self) -> Result<Vec<(String, String)>> {
        let _files = self.files.read().await;
        let mut stream = self
            .state_index
            .query()
            .select(Select::columns(&["row_ref", "description_hash"]))
            .execute()
            .await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let row_ref = column::<StringArray>(&batch, "row_ref")?;
            let hash = column::<StringArray>(&batch, "description_hash")?;
            for i in 0..batch.num_rows() {
                out.push((row_ref.value(i).to_string(), hash.value(i).to_string()));
            }
        }
        Ok(out)
    }

    /// Parallel small-K search of the ledger projections (§8): the vector
    /// space finds, SQL answers — hits carry the back-reference and the
    /// hash so assembly can spot a stale projection.
    ///
    /// `within` restricts the search to those row refs (a `where`
    /// selection, §8.3) as a pushed-down prefilter, so rows outside the
    /// selection can never occupy the top-K; an empty selection finds
    /// nothing.
    pub async fn search_state(
        &self,
        query: &[f32],
        k: usize,
        within: Option<&[String]>,
    ) -> Result<Vec<StateHit>> {
        if query.len() != self.dim {
            return Err(StoreError::Arrow(format!(
                "query vector has {} dims, partition model is {}",
                query.len(),
                self.dim
            )));
        }
        let _files = self.files.read().await;
        let mut q = self
            .state_index
            .query()
            .nearest_to(query)?
            .distance_type(lancedb::DistanceType::Cosine)
            .limit(k.max(1));
        if let Some(refs) = within {
            if refs.is_empty() {
                return Ok(Vec::new());
            }
            let alts: Vec<String> = refs
                .iter()
                .map(|r| Ok(format!("'{}'", escape_literal(r)?)))
                .collect::<Result<_>>()?;
            q = q.only_if(format!("row_ref IN ({})", alts.join(", ")));
        }
        let mut stream = q.execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let row_ref = column::<StringArray>(&batch, "row_ref")?;
            let text = column::<StringArray>(&batch, "text")?;
            let colbert = column::<lancedb::arrow::arrow_array::BinaryArray>(&batch, "colbert")?;
            let tokens =
                column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "colbert_tokens")?;
            let hash = column::<StringArray>(&batch, "description_hash")?;
            let embedded = column::<StringArray>(&batch, "embedded_at")?;
            let distance =
                column::<lancedb::arrow::arrow_array::Float32Array>(&batch, "_distance")?;
            for i in 0..batch.num_rows() {
                out.push(StateHit {
                    row_ref: row_ref.value(i).to_string(),
                    text: text.value(i).to_string(),
                    colbert: (!colbert.is_null(i)).then(|| colbert.value(i).to_vec()),
                    colbert_tokens: tokens.value(i),
                    description_hash: hash.value(i).to_string(),
                    embedded_at: embedded.value(i).to_string(),
                    distance: distance.value(i),
                });
            }
        }
        Ok(out)
    }

    /// Every chunk of one version in document order — the positional
    /// index behind `outline` / `context` / `section` (§8.5).
    pub async fn version_chunks(&self, version_id: &str) -> Result<Vec<ChunkText>> {
        let pred = format!("version_id = '{}'", safe_id(version_id)?);
        let _files = self.files.read().await;
        let mut stream = self
            .chunks
            .query()
            .select(Select::columns(&["chunk_index", "breadcrumb", "text"]))
            .only_if(pred)
            .execute()
            .await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let idx = column::<lancedb::arrow::arrow_array::Int32Array>(&batch, "chunk_index")?;
            let breadcrumb = column::<StringArray>(&batch, "breadcrumb")?;
            let text = column::<StringArray>(&batch, "text")?;
            for i in 0..batch.num_rows() {
                out.push(ChunkText {
                    chunk_index: idx.value(i),
                    breadcrumb: breadcrumb.value(i).to_string(),
                    text: text.value(i).to_string(),
                });
            }
        }
        out.sort_by_key(|c| c.chunk_index);
        Ok(out)
    }

    pub async fn version_chunk_count(&self, version_id: &str) -> Result<usize> {
        self.chunk_count(Some(format!("version_id = '{}'", safe_id(version_id)?)))
            .await
    }

    /// One narrow scan for the navigation links of a search page. Missing
    /// versions have no chunks, including a version superseded during search.
    pub async fn version_chunk_counts(
        &self,
        versions: &[String],
    ) -> Result<std::collections::HashMap<String, usize>> {
        let mut counts = std::collections::HashMap::new();
        if versions.is_empty() {
            return Ok(counts);
        }
        let _files = self.files.read().await;
        let mut rows = self
            .chunks
            .query()
            .only_if(version_predicate(versions)?)
            .select(Select::columns(&["version_id"]))
            .execute()
            .await?;
        while let Some(batch) = rows.try_next().await.map_err(arrow_err)? {
            let ids = column::<StringArray>(&batch, "version_id")?;
            for i in 0..batch.num_rows() {
                *counts.entry(ids.value(i).to_owned()).or_default() += 1;
            }
        }
        Ok(counts)
    }

    /// (entity_id, version_id) of every version carrying this exact title —
    /// the learn dup-gate resolves which of those are CURRENT via shadow.
    pub async fn find_by_title(&self, title: &str) -> Result<Vec<(String, String)>> {
        let pred = format!("title = '{}'", escape_literal(title)?);
        let _files = self.files.read().await;
        if let Some(matches) = self.write_lookup.lock().await.find(self, title).await? {
            return Ok(matches);
        }
        let mut stream = self
            .records
            .query()
            .only_if(pred)
            .select(Select::columns(&["entity_id", "version_id"]))
            .execute()
            .await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            let entity = column::<StringArray>(&batch, "entity_id")?;
            let version = column::<StringArray>(&batch, "version_id")?;
            for i in 0..batch.num_rows() {
                out.push((entity.value(i).to_string(), version.value(i).to_string()));
            }
        }
        Ok(out)
    }

    /// Full rows for envelope assembly, by version id.
    pub async fn fetch_records(&self, version_ids: &[String]) -> Result<Vec<RecordRow>> {
        if version_ids.is_empty() {
            return Ok(Vec::new());
        }
        let pred = version_predicate(version_ids)?;
        let _files = self.files.read().await;
        let mut stream = self.records.query().only_if(pred).execute().await?;
        let mut out = Vec::new();
        while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
            decode_records(&batch, &mut out)?;
        }
        Ok(out)
    }
}

fn version_predicate(ids: &[String]) -> Result<String> {
    let ids = ids
        .iter()
        .map(|v| Ok(format!("'{}'", safe_id(v)?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(format!("version_id IN ({})", ids.join(", ")))
}

/// Decode `records` rows. The `query` column is optional here: it is the
/// one column a stale-format table may lack, and `braind reembed` reads
/// such tables to rebuild them.
fn decode_records(batch: &RecordBatch, out: &mut Vec<RecordRow>) -> Result<()> {
    let entity = column::<StringArray>(batch, "entity_id")?;
    let version = column::<StringArray>(batch, "version_id")?;
    let rev = column::<Int64Array>(batch, "rev")?;
    let created = column::<StringArray>(batch, "created_at")?;
    let kind = column::<StringArray>(batch, "kind")?;
    let tier = column::<StringArray>(batch, "tier")?;
    let title = column::<StringArray>(batch, "title")?;
    let body = column::<StringArray>(batch, "body")?;
    let topics = column::<ListArray>(batch, "topics")?;
    let tags = column::<ListArray>(batch, "tags")?;
    let confidence = column::<lancedb::arrow::arrow_array::Float32Array>(batch, "confidence")?;
    let needs = column::<BooleanArray>(batch, "needs_evidence")?;
    let evidence = column::<StringArray>(batch, "evidence")?;
    let links = column::<StringArray>(batch, "links")?;
    let origin = column::<StringArray>(batch, "origin")?;
    let tomb = column::<BooleanArray>(batch, "tombstone")?;
    let reason = column::<StringArray>(batch, "reason")?;
    let query = batch
        .column_by_name("query")
        .and_then(|c| c.as_any().downcast_ref::<StringArray>());
    for i in 0..batch.num_rows() {
        out.push(RecordRow {
            entity_id: entity.value(i).to_string(),
            version_id: version.value(i).to_string(),
            rev: rev.value(i),
            created_at: created.value(i).to_string(),
            kind: kind.value(i).to_string(),
            tier: tier.value(i).to_string(),
            title: title.value(i).to_string(),
            body: body.value(i).to_string(),
            topics: list_strings(topics, i)?,
            tags: list_strings(tags, i)?,
            confidence: confidence.value(i),
            needs_evidence: needs.value(i),
            evidence: evidence.value(i).to_string(),
            links: serde_json::from_str(links.value(i)).map_err(arrow_err)?,
            origin: origin.value(i).to_string(),
            tombstone: tomb.value(i),
            reason: (!reason.is_null(i)).then(|| reason.value(i).to_string()),
            query: query.and_then(|q| (!q.is_null(i)).then(|| q.value(i).to_string())),
        });
    }
    Ok(())
}

/// Every version in a partition's `records` table, whatever its format —
/// the input of a rebuild (`braind reembed`). Opens the table directly,
/// without the shape checks that refuse stale tables at a normal open.
pub async fn scan_all_records(lance_dir: &Path) -> Result<Vec<RecordRow>> {
    let uri = lance_dir.to_str().ok_or_else(|| {
        StoreError::Arrow(format!("non-UTF-8 partition path: {}", lance_dir.display()))
    })?;
    let conn = lancedb::connect(uri).execute().await?;
    if !conn
        .table_names()
        .execute()
        .await?
        .iter()
        .any(|n| n == "records")
    {
        return Ok(Vec::new());
    }
    let table = conn.open_table("records").execute().await?;
    let mut stream = table.query().execute().await?;
    let mut out = Vec::new();
    while let Some(batch) = stream.try_next().await.map_err(arrow_err)? {
        decode_records(&batch, &mut out)?;
    }
    Ok(out)
}

/// Stamp a version's chunk rows with everything search pushes down,
/// from the record: [`publish`] owns this, and a rebuild must apply the
/// identical denormalization.
pub fn denormalize(record: &RecordRow, chunks: &mut [ChunkRow]) {
    let expanded_topics = expand_topics(&record.topics);
    for c in chunks {
        c.version_id = record.version_id.clone();
        c.entity_id = record.entity_id.clone();
        c.created_at = record.created_at.clone();
        c.tier = record.tier.clone();
        c.kind = record.kind.clone();
        c.topics = expanded_topics.clone();
        c.tags = record.tags.clone();
        c.confidence = record.confidence;
    }
}

/// Run a write sequence in its own task, so that a caller dropping its
/// future (a disconnected client) cannot leave it half done. Sequences run
/// one at a time per partition; [`Knowledge::settled`] waits for one.
async fn detached<T, F, Fut>(partition: &Partition, knowledge: &Knowledge, write: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(Partition, Knowledge) -> Fut,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    let writing = knowledge.writing.clone().lock_owned().await;
    let write = write(partition.handle(), knowledge.handle());
    let task = tokio::spawn(async move {
        let _writing = writing;
        write.await
    });
    match task.await {
        Ok(result) => result,
        Err(e) => match e.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(e) => Err(std::io::Error::other(e).into()),
        },
    }
}

/// The ordered write pipeline (DESIGN-v1 §8): the `records` append is the
/// publication point; the intent marker makes every crash window exactly
/// recoverable. The caller (daemon) holds the brain's write mutex. Once
/// started it runs to completion even if this future is dropped.
pub async fn publish(
    partition: &Partition,
    knowledge: &Knowledge,
    record: RecordRow,
    chunks: Vec<ChunkRow>,
) -> Result<VersionMeta> {
    detached(partition, knowledge, |p, k| async move {
        publish_inner(&p, &k, record, chunks, true).await
    })
    .await
}

/// The historical-import seam (E3 review): the identical ordered
/// pipeline, but the publication derives NO bus outbox emit —
/// imported v0 history (every chain member, superseded or head)
/// must never surface as fresh completion events when the migrated
/// brain opens. Crash recovery INSIDE the import takes the same
/// seam (its heal is historical too); recovery of LIVE writes on a
/// daemon-opened handle still emits exactly once via [`heal`].
pub async fn publish_historical(
    partition: &Partition,
    knowledge: &Knowledge,
    record: RecordRow,
    chunks: Vec<ChunkRow>,
) -> Result<VersionMeta> {
    detached(partition, knowledge, |p, k| async move {
        publish_inner(&p, &k, record, chunks, false).await
    })
    .await
}

async fn publish_inner(
    partition: &Partition,
    knowledge: &Knowledge,
    mut record: RecordRow,
    mut chunks: Vec<ChunkRow>,
    live: bool,
) -> Result<VersionMeta> {
    partition.check_writable()?;
    // Ids ride in predicates and intent rows: validate BEFORE any state
    // lands, or a bad id becomes a durable, unhealable intent.
    safe_id(&record.entity_id)?;
    safe_id(&record.version_id)?;
    // A tombstone retires the entity from search entirely; chunks under
    // the tombstone's own version id would survive step (3) forever.
    if record.tombstone && !chunks.is_empty() {
        return Err(StoreError::InvalidPublication(
            "a tombstone publication must not carry chunks".into(),
        ));
    }
    // rev from the authoritative table — never the shadow cache.
    record.rev = crate::revision_kernel::next_revision(knowledge.max_rev(&record.entity_id).await?)
        .ok_or_else(|| StoreError::InvalidPublication("record revision exhausted".into()))?;
    // publish OWNS denormalization: every predicate-pushdown field on the
    // chunk rows is overwritten from the record, so a caller can never
    // desynchronize the search index from the published version. Topics
    // are ancestor-expanded so parent-topic filters match subtrees.
    denormalize(&record, &mut chunks);
    let meta = record.version_meta();

    // Pre-publication window: an error after chunks landed but before the
    // records row would otherwise leave live orphans in the search table.
    let pre = async {
        partition.begin_pending(&record.version_id, &record.entity_id)?; // (0)
        knowledge.append_chunks(&chunks).await?; // (1)
        knowledge.append_record(&record).await // (2) — published
    };
    if let Err(e) = pre.await {
        tracing::warn!(error = %e, version = %record.version_id,
            "publication failed before/at the records append; healing");
        if let Err(heal_err) = heal_inner(partition, knowledge, live).await {
            partition.poison();
            tracing::error!(error = %heal_err,
                "heal after failed publication also failed; partition poisoned until reopen");
        }
        return Err(e);
    }

    let post = async {
        knowledge
            .delete_entity_chunks_except(&record.entity_id, &record.version_id)
            .await?; // (3)
        let lv = knowledge.records_version().await?;
        if live {
            partition.finish_publish(&meta, lv) // (4)
        } else {
            partition.finish_publish_historical(&meta, lv) // (4), no emit
        }
    };
    if let Err(e) = post.await {
        tracing::warn!(error = %e, version = %record.version_id,
            "post-publication step failed; attempting inline catch-up");
        if let Err(heal_err) = heal_inner(partition, knowledge, live).await {
            partition.poison();
            tracing::error!(error = %heal_err,
                "inline catch-up failed; partition poisoned until reopen");
            return Err(heal_err);
        }
    }
    Ok(meta)
}

/// Recovery at open (DESIGN-v1 §8). A pending write intent is NOT assumed
/// to be an orphan: the authoritative records table decides — a published
/// version has its publication completed; only an unpublished one has its
/// chunks deleted. Then every pending hard forget is completed.
pub async fn heal(partition: &Partition, knowledge: &Knowledge) -> Result<()> {
    heal_inner(partition, knowledge, true).await?;
    maintenance::finish_hard_forgets(partition, knowledge).await?;
    Ok(())
}

/// Reconcile every surviving write intent against the
/// authoritative records table — the first phase of [`heal`],
/// exposed for callers that must resolve intents at a moment
/// other than open (9605 turn-7 F1: bundle closeout, whose
/// SQLite probe cannot see an unstamped intent whose version
/// DID publish to Lance). A published version has its
/// publication completed through `finish_publish` (which
/// stamps qualification and lands any owed bus emit, exactly
/// once); a never-published one is a true orphan and its
/// chunks and intent are cleared. After this returns, every
/// intent that could still produce a qualification stamp has
/// either produced it or been proven an orphan — EXCEPT when
/// `finish_publish`'s own emit step is the write that keeps
/// failing: the publication stands by design, the intent is
/// deliberately kept for a later heal, and this function
/// still returns success (9605 turn-8 F1). Callers that act
/// on the proof — above all a closeout that would delete the
/// stores — must therefore verify the outcome with
/// [`unresolved_published_intents`] while holding whatever
/// writer exclusion keeps a new publish from starting
/// mid-reconcile (the daemon's per-brain write lock). Any
/// error leaves the intents it could not resolve in place
/// for a later heal.
pub async fn reconcile_pending_writes(partition: &Partition, knowledge: &Knowledge) -> Result<()> {
    reconcile_pending_writes_inner(partition, knowledge, true).await
}

/// The surviving write intents whose versions are
/// AUTHORITATIVELY published in the records table and still
/// owe a bus completion — non-tombstone, with a topic that
/// parses as a tag in the one namespace (the closed emit
/// rule `finish_publish` derives) — as `version_id`s, in
/// intent order. This exists because a successful
/// reconciliation is not by itself proof that qualification
/// was durably established: `finish_publish` preserves
/// ordinary publish success on emit errors by keeping the
/// intent, so if the qualification write itself keeps
/// failing, reconciliation returns success while the version
/// still owes its completion and the SQLite backlog probe
/// cannot prove it (the intent is unstamped, and once
/// superseded it is noncurrent too). When an emit lands, its
/// transaction deletes the intent, so a surviving intent for
/// a published tagged version is exactly a completion whose
/// qualification is not durably established — loud and
/// recoverable by a later heal, but never something a
/// closeout may delete over. A never-published intent (true
/// orphan), a tombstone version, and an untagged version owe
/// nothing and never appear here.
pub async fn unresolved_published_intents(
    partition: &Partition,
    knowledge: &Knowledge,
) -> Result<Vec<String>> {
    let mut unresolved = Vec::new();
    for (version_id, _entity_id) in partition.pending_writes()? {
        // A durable delivery receipt is terminal (64a6 F3): the
        // outbox insert precedes the intent/obligation cleanup
        // in its transaction, so a cleanup fault can leave a
        // stamped intent standing BESIDE a delivered, receipted
        // outbox row. That completion needs no recovery, so it
        // must not block closeout while the cleanup faults.
        if partition
            .bus()
            .has_published_receipt(&crate::bus::source_event_id_for_version(&version_id))?
        {
            continue;
        }
        let Some(meta) = knowledge.get_version_meta(&version_id).await? else {
            continue;
        };
        if !meta.tombstone && meta.topics.iter().any(|t| BrainName::parse(t).is_ok()) {
            unresolved.push(version_id);
        }
    }
    Ok(unresolved)
}

async fn reconcile_pending_writes_inner(
    partition: &Partition,
    knowledge: &Knowledge,
    live: bool,
) -> Result<()> {
    for (version_id, entity_id) in partition.pending_writes()? {
        // Check the delivery receipt BEFORE any fallible
        // cleanup for this version (64a6 turn-2 F3): a durably
        // receipted completion is terminal, so its remaining
        // intent/obligation cleanup is never re-attempted
        // here — a cleanup fault (the `pending_writes` DELETE
        // inside `finish_publish` propagates, outside its
        // emit-error preserve path) can neither fail
        // reconciliation nor resurrect the obligation.
        // Versions without a receipt reconcile exactly as
        // before, and a receipt-lookup error still propagates:
        // it prevents the delivery state from being
        // established at all.
        if live
            && partition
                .bus()
                .has_published_receipt(&crate::bus::source_event_id_for_version(&version_id))?
        {
            continue;
        }
        match knowledge.get_version_meta(&version_id).await? {
            Some(meta) => {
                // Published. Only newest-for-its-entity may claim the
                // current chunk set — an older pending version (possible
                // only if later writes superseded it before heal ran) is
                // already shadowed: its chunks just get dropped.
                let newest = knowledge.max_rev(&entity_id).await?;
                if meta.rev == newest {
                    knowledge
                        .delete_entity_chunks_except(&entity_id, &version_id)
                        .await?;
                } else {
                    knowledge.delete_version_chunks(&version_id).await?;
                }
                let lv = knowledge.records_version().await?;
                if live {
                    partition.finish_publish(&meta, lv)?;
                } else {
                    partition.finish_publish_historical(&meta, lv)?;
                }
            }
            None => {
                // Never published: the chunks (if any landed) are orphans.
                knowledge.delete_version_chunks(&version_id).await?;
                partition.clear_pending(&version_id)?;
            }
        }
    }
    Ok(())
}

/// The indexing half of [`heal`], also run inline after a failed
/// publication step.
async fn heal_inner(partition: &Partition, knowledge: &Knowledge, live: bool) -> Result<()> {
    // Freshness is judged on what was found: reconciling stamps the current
    // records version after folding in only the pending versions.
    let stale = partition.lance_version()? != Some(knowledge.records_version().await?);
    reconcile_pending_writes_inner(partition, knowledge, live).await?;

    // Freshness: derived indexes must match the records-table version AND
    // this build's derivation of them.
    let lv = knowledge.records_version().await?;
    if stale
        || partition.lance_version()? != Some(lv)
        || partition.index_format()? != Some(INDEX_FORMAT)
    {
        let scan = knowledge.scan_version_meta().await?;
        partition.rebuild_indexes(scan, Some(lv))?;
    }

    // Tombstone sweep: chunk rows carrying a tombstoned entity (pre-guard
    // writes, crash windows, any future bug of the same shape) are dead
    // weight in the candidate pool — remove them physically.
    let tombs = partition.tombstoned_entities()?;
    for batch in tombs.chunks(100) {
        let ids: Vec<String> = batch
            .iter()
            .map(|e| Ok(format!("'{}'", safe_id(e)?)))
            .collect::<Result<_>>()?;
        knowledge
            .chunks
            .delete(format!("entity_id IN ({})", ids.join(", ")).as_str())
            .await?;
    }

    // Chunk denorm format: a fresh partition (empty records) is stamped
    // current; a populated one on an older format keeps working but its
    // pre-upgrade rows can miss the newer pushdown predicates — warn and
    // direct to the rebuilder instead of attempting a lossy in-place fix.
    // The knowledge FORMAT stamp covers what the column shapes cannot: the
    // semantics of what is stored (denormalized topics, f16 matrices, the
    // row_ref scheme, canonical references). A stale stamp refuses at open (pre-launch: no
    // in-place migration; `braind reembed` is the rebuild path).
    match partition.knowledge_format()? {
        Some(v) if v == KNOWLEDGE_FORMAT => {}
        None if knowledge.record_count().await? == 0 => {
            partition.set_knowledge_format(KNOWLEDGE_FORMAT)?;
        }
        stored => {
            return Err(StoreError::KnowledgeSchemaBehind {
                path: partition.lance_dir().display().to_string(),
                detail: format!(
                    "knowledge_format {} (this build writes {KNOWLEDGE_FORMAT})",
                    stored.map_or("unset".to_string(), |v| v.to_string())
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Manifest;
    use brain_core::{BrainName, HostOrigin};
    use chrono::Utc;

    const DIM: usize = 8;

    fn manifest(brain: &str) -> Manifest {
        Manifest {
            brain: BrainName::parse(brain).unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "test-model".into(),
            model_revision: "rev0".into(),
            model_dim: DIM,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        }
    }

    fn record(entity: &str, version: &str, title: &str) -> RecordRow {
        RecordRow {
            entity_id: entity.into(),
            version_id: version.into(),
            rev: 0,
            created_at: now_ts(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: title.into(),
            body: format!("{title} body"),
            topics: vec!["test/topic".into()],
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![("supports".into(), "other:e9".into())],
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        }
    }

    fn chunk(entity: &str, version: &str, idx: i32) -> ChunkRow {
        ChunkRow {
            version_id: version.into(),
            entity_id: entity.into(),
            chunk_index: idx,
            breadcrumb: String::new(),
            text: format!("chunk {idx}"),
            dense: Some(vec![0.1; DIM]),
            colbert: Some(vec![0u8; 4]),
            colbert_tokens: 1,
            created_at: now_ts(),
            tier: "learned".into(),
            kind: "insight".into(),
            topics: vec!["test/topic".into()],
            tags: vec![],
            confidence: 0.8,
        }
    }

    async fn setup(dir: &Path) -> (Partition, Knowledge) {
        let p = Partition::create(dir, &manifest("b")).unwrap();
        let k = Knowledge::open_or_create(&p.lance_dir(), DIM)
            .await
            .unwrap();
        (p, k)
    }

    #[tokio::test]
    async fn open_or_create_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        assert_eq!(k.record_count().await.unwrap(), 0);
        drop(k);
        let again = Knowledge::open_or_create(&p.lance_dir(), DIM)
            .await
            .unwrap();
        assert_eq!(again.record_count().await.unwrap(), 0);
    }

    // M9: entity_versions/scan_records read the full append-only history.
    #[tokio::test]
    async fn entity_versions_and_scan_records_return_full_history() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(
            &p,
            &k,
            record("e1", "v1", "first"),
            vec![chunk("e1", "v1", 0)],
        )
        .await
        .unwrap();
        publish(
            &p,
            &k,
            record("e1", "v2", "second"),
            vec![chunk("e1", "v2", 0)],
        )
        .await
        .unwrap();
        publish(
            &p,
            &k,
            record("e2", "w1", "other"),
            vec![chunk("e2", "w1", 0)],
        )
        .await
        .unwrap();
        let vs = k.entity_versions("e1").await.unwrap();
        assert_eq!(
            vs.iter().map(|r| r.version_id.as_str()).collect::<Vec<_>>(),
            ["v1", "v2"]
        );
        assert!(vs.windows(2).all(|w| w[0].rev < w[1].rev));
        assert!(k.entity_versions("nope").await.unwrap().is_empty());
        let all = k.scan_records().await.unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().filter(|r| r.entity_id == "e1").count(), 2);
    }

    #[tokio::test]
    async fn publish_revise_tombstone_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;

        // v1: two chunks.
        let meta = publish(
            &p,
            &k,
            record("e1", "v1", "first"),
            vec![chunk("e1", "v1", 0), chunk("e1", "v1", 1)],
        )
        .await
        .unwrap();
        assert_eq!(meta.rev, 1);
        assert_eq!(k.chunk_count(None).await.unwrap(), 2);
        let s = p.resolve("e1").unwrap().unwrap();
        assert_eq!((s.current_version_id.as_str(), s.current_rev), ("v1", 1));
        assert!(p.pending_writes().unwrap().is_empty());
        assert_eq!(p.backlinks("other:e9").unwrap().len(), 1);

        // Revision: one chunk; the old version's chunks must be gone.
        let meta = publish(
            &p,
            &k,
            record("e1", "v2", "second"),
            vec![chunk("e1", "v2", 0)],
        )
        .await
        .unwrap();
        assert_eq!(meta.rev, 2);
        assert_eq!(k.chunk_count(None).await.unwrap(), 1);
        assert_eq!(
            k.chunk_count(Some("version_id = 'v2'".into()))
                .await
                .unwrap(),
            1
        );
        assert_eq!(p.resolve("e1").unwrap().unwrap().current_rev, 2);
        // records keeps full history.
        assert_eq!(k.record_count().await.unwrap(), 2);

        // Tombstone: no chunks remain, shadow marks it.
        let mut tomb = record("e1", "v3", "tomb");
        tomb.tombstone = true;
        tomb.links = vec![];
        tomb.reason = Some("test retire".into());
        publish(&p, &k, tomb, vec![]).await.unwrap();
        assert_eq!(k.chunk_count(None).await.unwrap(), 0);
        let s = p.resolve("e1").unwrap().unwrap();
        assert!(s.tombstoned);
        assert_eq!(s.current_rev, 3);
        assert!(p.backlinks("other:e9").unwrap().is_empty());

        // Freshness stamp aligned.
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
    }

    #[tokio::test]
    async fn batch_navigation_counts_match_individual_counts_and_reject_invalid_ids() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, k) = setup(&dir.path().join("b")).await;
        k.append_chunks(&[
            chunk("a", "v1", 0),
            chunk("a", "v1", 1),
            chunk("b", "v2", 0),
        ])
        .await
        .unwrap();
        let ids = ["v1", "v2", "missing", "v2"].map(str::to_owned);
        let counts = k.version_chunk_counts(&ids).await.unwrap();
        for id in ids {
            assert_eq!(
                counts.get(&id).copied().unwrap_or_default(),
                k.version_chunk_count(&id).await.unwrap()
            );
        }
        assert!(k.version_chunk_counts(&[]).await.unwrap().is_empty());
        assert!(k.version_chunk_counts(&["bad'".into()]).await.is_err());
    }

    #[tokio::test]
    async fn write_lookup_tracks_authoritative_commits_and_misses_on_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        assert!(k.find_by_title("can't").await.unwrap().is_empty());
        let mut a = record("e", "v1", "can't");
        a.rev = 3;
        let mut b = record("e", "v2", "lower");
        b.rev = 2;
        k.append_records(&[a, b]).await.unwrap();
        assert_eq!(k.max_rev("e").await.unwrap(), 3);
        assert_eq!(
            k.find_by_title("can't").await.unwrap(),
            [("e".into(), "v1".into())]
        );
        assert!(k.find_by_title("bad\0title").await.is_err());
        assert!(k.max_rev("e'").await.is_err());

        // Simulate cancellation after a durable append but before updating
        // the in-memory projection. A following commit must not mask the gap.
        let mut high = record("e", "v3", "unseen");
        high.rev = i64::MAX;
        k.records
            .add(records_batch(&[high]).unwrap())
            .execute()
            .await
            .unwrap();
        assert_eq!(k.max_rev("e").await.unwrap(), i64::MAX);
        k.append_record(&record("x", "v4", "different"))
            .await
            .unwrap();
        assert_eq!(
            k.find_by_title("unseen").await.unwrap(),
            [("e".into(), "v3".into())]
        );
        let err = publish(&p, &k, record("e", "v5", "no wrap"), vec![])
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidPublication(_)));
        assert!(p.pending_writes().unwrap().is_empty());
        assert_eq!(k.record_count().await.unwrap(), 4);
    }

    #[tokio::test]
    async fn rev_comes_from_records_not_shadow() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b");
        let (p, k) = setup(&path).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e1", "v2", "b"), vec![chunk("e1", "v2", 0)])
            .await
            .unwrap();

        // Sabotage the shadow cache (simulates it lagging the records
        // table after a partial failure): rev must still come out 3.
        let raw = rusqlite::Connection::open(path.join(crate::partition::STATE_DB)).unwrap();
        raw.execute("DELETE FROM shadow", []).unwrap();
        drop(raw);

        let meta = publish(&p, &k, record("e1", "v3", "c"), vec![chunk("e1", "v3", 0)])
            .await
            .unwrap();
        assert_eq!(meta.rev, 3, "rev must derive from the authoritative table");
    }

    #[tokio::test]
    async fn heal_deletes_true_orphans_and_completes_published() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();

        // Window A — died after (1): intent + chunks, no records row.
        p.begin_pending("vA", "e1").unwrap();
        k.append_chunks(&[chunk("e1", "vA", 0)]).await.unwrap();

        heal(&p, &k).await.unwrap();
        assert_eq!(
            k.chunk_count(Some("version_id = 'vA'".into()))
                .await
                .unwrap(),
            0,
            "orphan chunks deleted"
        );
        assert!(p.pending_writes().unwrap().is_empty());
        // The published record's chunks are untouched.
        assert_eq!(
            k.chunk_count(Some("version_id = 'v1'".into()))
                .await
                .unwrap(),
            1,
            "published chunks must survive heal"
        );
        assert_eq!(p.resolve("e1").unwrap().unwrap().current_rev, 1);

        // Window B — died after (2): intent + chunks + records row, but no
        // step 3/4. Heal must COMPLETE the publication, not orphan it.
        let mut rec = record("e1", "vB", "b");
        rec.rev = k.max_rev("e1").await.unwrap() + 1;
        p.begin_pending("vB", "e1").unwrap();
        k.append_chunks(&[chunk("e1", "vB", 0)]).await.unwrap();
        k.append_record(&rec).await.unwrap();

        heal(&p, &k).await.unwrap();
        let s = p.resolve("e1").unwrap().unwrap();
        assert_eq!((s.current_version_id.as_str(), s.current_rev), ("vB", 2));
        assert_eq!(
            k.chunk_count(Some("version_id = 'vB'".into()))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            k.chunk_count(Some("version_id = 'v1'".into()))
                .await
                .unwrap(),
            0,
            "superseded version's chunks removed by completion"
        );
        assert!(p.pending_writes().unwrap().is_empty());
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
    }

    // (E3-d, item 26) a tagged publish emits exactly one outbox row
    // under ULID(version_id); a publish that crashed after its
    // records append emits it through heal — still exactly once.
    #[tokio::test]
    async fn tagged_publish_emits_once_and_heal_completes_the_emit() {
        use crate::bus::{source_event_id_for_version, EventClass};
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        // record() carries topics ["test/topic"] — its bus tags.
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].source_event_id, source_event_id_for_version("v1"));
        assert_eq!(
            rows[0].target_brain, "b",
            "the source brain is its own space"
        );
        assert_eq!(rows[0].class, EventClass::Completion);
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["tags"], serde_json::json!(["test/topic"]));
        assert_eq!(payload["data"]["record_ref"], "b:e1");
        assert_eq!(payload["data"]["version_id"], "v1");

        // Crash window: intent + chunks + records row landed, step (4)
        // never ran. Heal completes the publish AND its emit, once.
        let mut rec = record("e1", "vB", "b");
        rec.rev = k.max_rev("e1").await.unwrap() + 1;
        p.begin_pending("vB", "e1").unwrap();
        k.append_chunks(&[chunk("e1", "vB", 0)]).await.unwrap();
        k.append_record(&rec).await.unwrap();
        heal(&p, &k).await.unwrap();
        heal(&p, &k).await.unwrap(); // a second heal is not a second emit
        let rows = p.bus().drain_outbox(10).unwrap();
        let vb: Vec<_> = rows
            .iter()
            .filter(|r| r.source_event_id == source_event_id_for_version("vB"))
            .collect();
        assert_eq!(vb.len(), 1, "healed publish emits at most once: {rows:?}");
        assert_eq!(rows.len(), 2, "v1 and vB, one logical event each");
    }

    // (E3 review F1) a failed outbox insert must NOT consume the
    // version's recovery intent: with a BEFORE INSERT trigger
    // aborting the emit, the publication stands but the pending
    // marker survives; once the fault is removed, heal queues the
    // identical emit — exactly one row, however often heal runs.
    #[tokio::test]
    async fn failed_outbox_insert_keeps_intent_until_heal_emits_once() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER e3_kill_outbox BEFORE INSERT ON bus_outbox \
                 BEGIN SELECT RAISE(ABORT, 'outbox insert fault'); END;",
            )
            .unwrap();
        }
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            1,
            "insert aborted, but the durable obligation counts as owed (9605 turn-3 F2)"
        );
        assert_eq!(
            p.pending_writes().unwrap().len(),
            1,
            "the recovery intent survives the failed enqueue"
        );
        {
            let conn = p.conn();
            conn.execute_batch("DROP TRIGGER e3_kill_outbox;").unwrap();
        }
        heal(&p, &k).await.unwrap();
        heal(&p, &k).await.unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "heal emits exactly once: {rows:?}");
        assert_eq!(rows[0].source_event_id, source_event_id_for_version("v1"));
        assert!(
            p.pending_writes().unwrap().is_empty(),
            "intent clears only after the emit lands"
        );
    }

    // (64a6 turn-1 F3) the pending_emissions DELETE faults AFTER
    // the outbox insert landed in the same transaction: the
    // publication stands, the stamped intent and obligation
    // survive, and the outbox row is deliverable. Once delivery
    // is durably receipted (published_event_id), the surviving
    // intent is NOT unresolved — a delivered completion is
    // terminal for closeout even while the cleanup fault stays
    // active. Without the receipt it stays unresolved.
    #[tokio::test]
    async fn delivered_completion_is_terminal_despite_cleanup_fault() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER kill_marker_delete BEFORE DELETE ON pending_emissions \
                 BEGIN SELECT RAISE(ABORT, 'marker cleanup fault'); END;",
            )
            .unwrap();
        }
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        // The outbox insert preceded the faulted DELETE: the row
        // landed, the intent was kept.
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "the outbox row landed: {rows:?}");
        assert_eq!(
            p.pending_writes().unwrap().len(),
            1,
            "the stamped intent survives the cleanup fault"
        );
        // No delivery evidence yet: still unresolved, fault or not.
        assert_eq!(
            unresolved_published_intents(&p, &k).await.unwrap(),
            vec!["v1".to_string()],
            "a tagged publication with no delivery receipt stays unresolved"
        );
        // Delivery lands and is durably receipted.
        let sid = source_event_id_for_version("v1");
        assert!(p
            .bus()
            .mark_published(&sid, &source_event_id_for_version("delivery-v1"))
            .unwrap());
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 0);
        // Reconciliation under the still-active fault keeps the
        // intent — and the delivered completion is terminal.
        reconcile_pending_writes(&p, &k).await.unwrap();
        assert_eq!(
            p.pending_writes().unwrap().len(),
            1,
            "the cleanup fault still holds the intent"
        );
        assert_eq!(
            unresolved_published_intents(&p, &k).await.unwrap(),
            Vec::<String>::new(),
            "a delivered completion must not block closeout over a cleanup fault"
        );
    }

    // (64a6 turn-2 F3) the same delivered state, but now the
    // `pending_writes` DELETE is the cleanup that faults: it
    // propagates out of `finish_publish` itself (outside the
    // emit-error preserve path), so reconciliation used to fail
    // before closeout ever reached its receipt check — a
    // delivered completion blocked every closeout retry while
    // its write-intent cleanup kept failing. The receipt must
    // be consulted BEFORE any fallible cleanup for that
    // version: reconciliation succeeds, the intent may stand,
    // and the version owes nothing.
    #[tokio::test]
    async fn delivered_completion_terminal_despite_pending_write_cleanup_fault() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER kill_marker_delete BEFORE DELETE ON pending_emissions \
                 BEGIN SELECT RAISE(ABORT, 'marker cleanup fault'); END;",
            )
            .unwrap();
        }
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "the outbox row landed: {rows:?}");
        let sid = source_event_id_for_version("v1");
        assert!(p
            .bus()
            .mark_published(&sid, &source_event_id_for_version("delivery-v1"))
            .unwrap());
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 0);
        // Clear the marker fault; fault the write-intent cleanup
        // instead — the remaining fallible cleanup for v1.
        {
            let conn = p.conn();
            conn.execute_batch(
                "DROP TRIGGER kill_marker_delete; \
                 CREATE TRIGGER kill_intent_delete BEFORE DELETE ON pending_writes \
                 BEGIN SELECT RAISE(ABORT, 'intent cleanup fault'); END;",
            )
            .unwrap();
        }
        reconcile_pending_writes(&p, &k)
            .await
            .expect("a receipted completion reconciles past its cleanup fault");
        assert_eq!(
            p.pending_writes().unwrap().len(),
            1,
            "the cleanup fault still holds the intent"
        );
        assert_eq!(
            unresolved_published_intents(&p, &k).await.unwrap(),
            Vec::<String>::new(),
            "the cleanup fault never resurrects the delivered obligation"
        );
    }

    // (9605 turn-2 F1) a failed outbox insert, then a RELEARN (or a
    // tombstone) lands before heal: the superseded version WAS
    // current when its learn succeeded, so its completion is still
    // owed — heal must emit one event for EACH qualifying version,
    // not drop the older intent because it is no longer current.
    #[tokio::test]
    async fn failed_insert_then_superseding_revision_still_emits_both() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let kill = |on: bool| {
            let conn = p.conn();
            conn.execute_batch(if on {
                "CREATE TRIGGER e3_kill_outbox BEFORE INSERT ON bus_outbox \
                 BEGIN SELECT RAISE(ABORT, 'outbox insert fault'); END;"
            } else {
                "DROP TRIGGER e3_kill_outbox;"
            })
            .unwrap();
        };
        kill(true);
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e2", "w1", "a"), vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            2,
            "inserts aborted, but both obligations count as owed (9605 turn-3 F2)"
        );
        assert_eq!(p.pending_writes().unwrap().len(), 2);
        kill(false);
        // Supersede BOTH before any heal runs: e1 by a relearn,
        // e2 by a tombstone.
        publish(&p, &k, record("e1", "v2", "b"), vec![chunk("e1", "v2", 0)])
            .await
            .unwrap();
        let mut tomb = record("e2", "w2", "tomb");
        tomb.tombstone = true;
        tomb.links = vec![];
        tomb.reason = Some("retire".into());
        publish(&p, &k, tomb, vec![]).await.unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            3,
            "v2's landed emit plus the two superseded versions' obligations"
        );
        heal(&p, &k).await.unwrap();
        heal(&p, &k).await.unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let mut ids: Vec<&str> = rows.iter().map(|r| r.source_event_id.as_str()).collect();
        ids.sort_unstable();
        let mut want = [
            source_event_id_for_version("v1"),
            source_event_id_for_version("v2"),
            source_event_id_for_version("w1"),
        ];
        want.sort();
        assert_eq!(
            ids,
            want.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "one event per qualifying version, superseded or not: {rows:?}"
        );
        assert!(
            p.pending_writes().unwrap().is_empty(),
            "every intent clears once its emit lands"
        );
    }

    // (9605 turn-3 F1a) failure to RECORD the qualification — the
    // pending_emissions INSERT itself faults — must be just as
    // recoverable as failure to enqueue: the version's write
    // intent (recorded before its records append, cleared only
    // when the emit lands) is itself durable proof the tagged
    // publish qualified, so a superseding revision landing before
    // heal cannot erase the superseded version's completion.
    #[tokio::test]
    async fn failed_obligation_insert_then_supersession_still_emits_both() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER kill_obligation BEFORE INSERT ON pending_emissions \
                 BEGIN SELECT RAISE(ABORT, 'obligation fault'); END;",
            )
            .unwrap();
        }
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        assert_eq!(p.pending_writes().unwrap().len(), 1, "the intent survives");
        assert_eq!(
            p.bus().drain_outbox(10).unwrap().len(),
            0,
            "nothing was enqueued"
        );
        {
            let conn = p.conn();
            conn.execute_batch("DROP TRIGGER kill_obligation;").unwrap();
        }
        // Supersede v1 before any heal runs.
        publish(&p, &k, record("e1", "v2", "b"), vec![chunk("e1", "v2", 0)])
            .await
            .unwrap();
        heal(&p, &k).await.unwrap();
        heal(&p, &k).await.unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let mut ids: Vec<&str> = rows.iter().map(|r| r.source_event_id.as_str()).collect();
        ids.sort_unstable();
        let mut want = [
            source_event_id_for_version("v1"),
            source_event_id_for_version("v2"),
        ];
        want.sort();
        assert_eq!(
            ids,
            want.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "one completion per qualifying version: {rows:?}"
        );
        assert!(p.pending_writes().unwrap().is_empty());
    }

    // (9605 turn-3 F1b) a genuine v7 partition: v1's outbox insert
    // failed before the v8 obligation table existed, v2 superseded
    // it, and the upgrade creates pending_emissions EMPTY. Heal —
    // the upgrade recovery — reconciles the outstanding intent
    // against the authoritative version metadata (v1's own record
    // topics) and still emits its completion exactly once.
    #[tokio::test]
    async fn v7_pending_intent_reconciles_after_upgrade() {
        use crate::bus::source_event_id_for_version;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b");
        let (p, k) = setup(&path).await;
        {
            let conn = p.conn();
            conn.execute_batch(
                "CREATE TRIGGER e3_kill_outbox BEFORE INSERT ON bus_outbox \
                 BEGIN SELECT RAISE(ABORT, 'outbox insert fault'); END;",
            )
            .unwrap();
        }
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        {
            let conn = p.conn();
            conn.execute_batch("DROP TRIGGER e3_kill_outbox;").unwrap();
        }
        publish(&p, &k, record("e1", "v2", "b"), vec![chunk("e1", "v2", 0)])
            .await
            .unwrap();
        assert_eq!(p.pending_writes().unwrap().len(), 1, "v1's intent is owed");
        drop(k);
        drop(p);
        // Rewind state.sqlite to the genuine v7 shape: no
        // pending_emissions table, no v9 admission columns,
        // stamped owned at v7.
        let raw = rusqlite::Connection::open(path.join(crate::partition::STATE_DB)).unwrap();
        raw.execute_batch(
            "DROP INDEX IF EXISTS idx_bus_events_admitted; \
             DROP INDEX IF EXISTS idx_bus_archive_admitted; \
             DROP INDEX IF EXISTS idx_bus_events_created; \
             DROP INDEX IF EXISTS idx_bus_acks_agent_state; \
             DROP TABLE pending_emissions; \
             ALTER TABLE bus_events DROP COLUMN admitted_at; \
             ALTER TABLE bus_events_archive DROP COLUMN admitted_at; \
             ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
             UPDATE manifest SET value = '7' WHERE key = 'schema_version'; \
             PRAGMA user_version = 7;",
        )
        .unwrap();
        drop(raw);
        // Reopen (the upgrade runs) and heal: v1's completion survives.
        let p = Partition::open(&path).unwrap();
        let k = Knowledge::open_or_create(&p.lance_dir(), DIM)
            .await
            .unwrap();
        heal(&p, &k).await.unwrap();
        heal(&p, &k).await.unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let mut ids: Vec<&str> = rows.iter().map(|r| r.source_event_id.as_str()).collect();
        ids.sort_unstable();
        let mut want = [
            source_event_id_for_version("v1"),
            source_event_id_for_version("v2"),
        ];
        want.sort();
        assert_eq!(
            ids,
            want.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "the upgraded partition still owes v1 exactly once: {rows:?}"
        );
        assert!(p.pending_writes().unwrap().is_empty());
    }

    // (9605 turn-2, unbounded metadata) a tagged publish carrying
    // 1,024 valid topics still succeeds AND queues its emit: the
    // routing topics ride `tags`, never a second copy in the body
    // footer, and the encoded target body stays within the bus cap.
    #[tokio::test]
    async fn wide_topic_list_publishes_and_emits_within_the_body_cap() {
        use crate::bus::{encode_outbox_body, source_event_id_for_version, EVENT_BODY_MAX};
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut rec = record("e1", "v1", "a");
        rec.topics = (0..1024)
            .map(|i| format!("topic{i:04}/{}", "x".repeat(50)))
            .collect();
        publish(&p, &k, rec, vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        assert!(
            p.pending_writes().unwrap().is_empty(),
            "the emit landed with the publication, no intent left behind"
        );
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].source_event_id, source_event_id_for_version("v1"));
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(
            payload["tags"].as_array().unwrap().len(),
            1024,
            "routing topics still ride the tags"
        );
        assert!(
            payload["data"].get("topics").is_none(),
            "topics are not duplicated into the body footer: {}",
            payload["data"]
        );
        assert_eq!(payload["data"]["record_ref"], "b:e1");
        let encoded = encode_outbox_body(payload["body"].as_str().unwrap(), &payload["data"]);
        assert!(
            encoded.len() <= EVENT_BODY_MAX,
            "encoded target body {} exceeds the cap",
            encoded.len()
        );
    }

    // (E3 review F7) historical import emits NOTHING — a tagged
    // revision chain lands silently — while a subsequent LIVE
    // tagged publish on the same handle still emits exactly once.
    #[tokio::test]
    async fn historical_import_emits_nothing_live_publish_still_emits() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish_historical(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish_historical(&p, &k, record("e1", "v2", "b"), vec![chunk("e1", "v2", 0)])
            .await
            .unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            0,
            "imported history is not fresh completions"
        );
        heal(&p, &k).await.unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            0,
            "heal invents nothing"
        );
        publish(&p, &k, record("e1", "v3", "c"), vec![chunk("e1", "v3", 0)])
            .await
            .unwrap();
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            1,
            "the live relearn emits once"
        );
    }

    // (E3-d) untagged learns emit NOTHING — no topics, no bus tag,
    // no event — over 100 writes; a tombstone never emits either.
    #[tokio::test]
    async fn untagged_publishes_and_tombstones_emit_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        for i in 0..100 {
            let entity = format!("e{i}");
            let version = format!("v{i}");
            let mut rec = record(&entity, &version, "t");
            rec.topics = vec![];
            publish(&p, &k, rec, vec![chunk(&entity, &version, 0)])
                .await
                .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap().0,
            0,
            "100 untagged publishes, zero outbox rows"
        );
        // A tombstone carrying topics still emits nothing.
        let mut tomb = record("e0", "vT", "t");
        tomb.tombstone = true;
        publish(&p, &k, tomb, vec![]).await.unwrap();
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 0);
    }

    #[tokio::test]
    async fn heal_rebuilds_on_stamp_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e2", "w1", "b"), vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();

        // Wipe the derived indexes and the stamp entirely.
        p.rebuild_indexes(std::iter::empty(), None).unwrap();
        assert!(p.resolve("e1").unwrap().is_none());

        heal(&p, &k).await.unwrap();
        assert_eq!(p.resolve("e1").unwrap().unwrap().current_rev, 1);
        assert_eq!(p.resolve("e2").unwrap().unwrap().current_rev, 1);
        assert_eq!(p.live_entity_count().unwrap(), 2);
    }

    #[tokio::test]
    async fn embed_failure_chunks_are_stored_nullable() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut c = chunk("e1", "v1", 0);
        c.dense = None; // embedding failed — isolation semantics
        publish(&p, &k, record("e1", "v1", "a"), vec![c])
            .await
            .unwrap();
        assert_eq!(k.chunk_count(None).await.unwrap(), 1);
        assert_eq!(
            k.chunk_count(Some("dense IS NULL".into())).await.unwrap(),
            1,
            "null dense is queryable (stage 1 skips it)"
        );
    }

    #[tokio::test]
    async fn malicious_ids_are_refused_not_escaped() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, k) = setup(&dir.path().join("b")).await;
        let err = k.max_rev("x' OR '1'='1").await.unwrap_err();
        assert!(matches!(err, StoreError::InvalidId(_)), "{err}");
        let err = k
            .delete_version_chunks("a; DROP TABLE chunks")
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidId(_)), "{err}");
    }

    #[tokio::test]
    async fn heal_sweeps_pre_guard_tombstone_chunks_and_stamps_format() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        assert_eq!(k.chunk_count(None).await.unwrap(), 1);

        // Simulate a pre-guard tombstone write: the records row lands and
        // the shadow marks it, but v1's chunks were never deleted.
        let mut tomb = record("e1", "v2", "tomb");
        tomb.tombstone = true;
        tomb.links = vec![];
        tomb.rev = 2;
        k.append_record(&tomb).await.unwrap();
        p.apply_version(&tomb.version_meta()).unwrap();
        assert_eq!(k.chunk_count(None).await.unwrap(), 1, "stale chunks linger");

        heal(&p, &k).await.unwrap();
        assert_eq!(
            k.chunk_count(None).await.unwrap(),
            0,
            "heal must sweep chunks of tombstoned entities"
        );

        // Fresh-partition format stamping happened along the way; a stale
        // stamp REFUSES at heal (reembed is the rebuild path).
        assert_eq!(p.knowledge_format().unwrap(), Some(KNOWLEDGE_FORMAT));
        p.set_knowledge_format(1).unwrap();
        let err = heal(&p, &k).await.unwrap_err();
        assert!(
            matches!(err, StoreError::KnowledgeSchemaBehind { ref detail, .. } if detail.contains("knowledge_format 1"))
                && err.to_string().contains("braind reembed"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn tombstone_with_chunks_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut tomb = record("e1", "v1", "t");
        tomb.tombstone = true;
        let err = publish(&p, &k, tomb, vec![chunk("e1", "v1", 0)])
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidPublication(_)), "{err}");
        assert!(
            p.pending_writes().unwrap().is_empty(),
            "refused before any state"
        );
        assert_eq!(k.record_count().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn invalid_ids_are_refused_before_any_state_lands() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let err = publish(&p, &k, record("e1", "bad id!", "t"), vec![])
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::InvalidId(_)), "{err}");
        assert!(p.pending_writes().unwrap().is_empty());
        assert_eq!(k.record_count().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn free_form_tags_are_searchable() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut r = record("e1", "v1", "tagged");
        r.tags = vec!["needs review".into(), "o'brien's".into()];
        publish(&p, &k, r, vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();

        for tag in ["needs review", "o'brien's"] {
            let hits = k
                .search_chunks(
                    &unit(0),
                    &SearchSpec {
                        k: 10,
                        tags: vec![tag.into()],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "tag {tag:?} must match");
        }
        // A non-matching quoted tag is escaped, not an error or injection.
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    tags: vec!["x') OR ('1'='1".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(hits.is_empty());
    }

    #[tokio::test]
    async fn parent_topic_filters_match_the_subtree() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut r = record("e1", "v1", "deep");
        r.topics = vec!["rust/async/channels".into()];
        publish(&p, &k, r, vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();

        for parent in ["rust", "rust/async", "rust/async/channels"] {
            let hits = k
                .search_chunks(
                    &unit(0),
                    &SearchSpec {
                        k: 10,
                        topics: vec![parent.into()],
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "topic {parent:?} must match the subtree");
        }
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    topics: vec!["rust/sync".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(hits.is_empty(), "sibling topic must not match");
    }

    #[tokio::test]
    async fn poisoned_partition_refuses_publish() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        p.poison();
        let err = publish(&p, &k, record("e1", "v1", "a"), vec![])
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::Poisoned(_)), "{err}");
    }
    #[tokio::test]
    async fn search_ranks_by_cosine_and_pushes_predicates_down() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;

        // Three near-orthogonal directions; e1 is the target.
        let mut c1 = chunk("e1", "v1", 0);
        c1.dense = Some(unit(0));
        let mut c2 = chunk("e2", "w1", 0);
        c2.dense = Some(unit(1));
        let mut c3 = chunk("e3", "x1", 0);
        c3.dense = Some(unit(2));

        let mut r1 = record("e1", "v1", "target");
        r1.confidence = 0.9;
        let mut r2 = record("e2", "w1", "insight-two");
        r2.confidence = 0.2;
        let mut r3 = record("e3", "x1", "old-decision");
        r3.kind = "decision".into();
        let old_ts = "2020-01-01T00:00:00.000000Z".to_string();
        r3.created_at = old_ts.clone();
        let mut c3_old = c3.clone();
        c3_old.created_at = old_ts;
        c3_old.kind = "decision".into();
        c3_old.confidence = r3.confidence;

        publish(&p, &k, r1, vec![c1]).await.unwrap();
        publish(&p, &k, r2, vec![c2]).await.unwrap();
        publish(&p, &k, r3, vec![c3_old]).await.unwrap();

        // Unfiltered: e1 closest to its own direction.
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].entity_id, "e1");
        assert!(hits[0].distance <= hits[1].distance);

        // Excluded entities never occupy a slot: the next nearest does.
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 2,
                    exclude_entities: vec!["e1".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut ids: Vec<&str> = hits.iter().map(|h| h.entity_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["e2", "e3"]);

        // kind filter.
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    kind: Some("decision".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            hits.iter()
                .map(|h| h.entity_id.as_str())
                .collect::<Vec<_>>(),
            ["e3"]
        );

        // min_confidence pushdown excludes the 0.2 record.
        let hits = k
            .search_chunks(
                &unit(1),
                &SearchSpec {
                    k: 10,
                    min_confidence: Some(0.5),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(hits.iter().all(|h| h.confidence >= 0.5));
        assert!(!hits.iter().any(|h| h.entity_id == "e2"));

        // Window floor drops the old learned record...
        let floor = "2025-01-01T00:00:00.000000Z".to_string();
        let hits = k
            .search_chunks(
                &unit(2),
                &SearchSpec {
                    k: 10,
                    window_floor: Some(floor.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            !hits.iter().any(|h| h.entity_id == "e3"),
            "old learned record aged out"
        );

        // ...but a seed-tier version of it stays in scope (pinned).
        let mut seed = record("e4", "s1", "seed-record");
        seed.tier = "seed".into();
        seed.created_at = "2020-01-01T00:00:00.000000Z".into();
        let mut cs = chunk("e4", "s1", 0);
        cs.dense = Some(unit(3));
        cs.tier = "seed".into();
        cs.created_at = "2020-01-01T00:00:00.000000Z".into();
        publish(&p, &k, seed, vec![cs]).await.unwrap();
        let hits = k
            .search_chunks(
                &unit(3),
                &SearchSpec {
                    k: 10,
                    window_floor: Some(floor),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.entity_id == "e4"),
            "seed tier bypasses the window"
        );

        // Topic filter (array_has pushdown).
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    topics: vec!["no/such/topic".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(hits.is_empty());
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    topics: vec!["test/topic".into()],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!hits.is_empty());
    }

    #[tokio::test]
    async fn null_dense_chunks_never_match_search() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut c = chunk("e1", "v1", 0);
        c.dense = None;
        publish(&p, &k, record("e1", "v1", "unembeddable"), vec![c])
            .await
            .unwrap();
        let hits = k
            .search_chunks(
                &unit(0),
                &SearchSpec {
                    k: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            hits.is_empty(),
            "embed-failure chunks are stored but unsearchable"
        );
    }

    // A repair rewrites stored rows in place; a row whose version has been
    // superseded since it was read must not come back.
    #[tokio::test]
    async fn replacing_chunks_rewrites_stored_rows_and_inserts_none() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut unembedded = chunk("e1", "v1", 0);
        unembedded.dense = None;
        publish(&p, &k, record("e1", "v1", "late"), vec![unembedded])
            .await
            .unwrap();
        let missing = k.unembedded_chunks().await.unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(
            (missing[0].version_id.as_str(), missing[0].chunk_index),
            ("v1", 0)
        );
        assert_eq!(k.searchable_chunk_count("v1").await.unwrap(), 0);

        k.replace_chunks(&[chunk("e1", "v1", 0), chunk("e1", "gone", 0)])
            .await
            .unwrap();
        assert!(k.unembedded_chunks().await.unwrap().is_empty());
        assert_eq!(k.searchable_chunk_count("v1").await.unwrap(), 1);
        assert_eq!(k.chunk_count(None).await.unwrap(), 1);
        let vectors = k.chunk_vectors().await.unwrap();
        assert_eq!(vectors[0].dense, chunk("e1", "v1", 0).dense);
    }

    #[tokio::test]
    async fn fetch_records_roundtrips_all_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let mut r = record("e1", "v1", "full");
        r.tags = vec!["code".into()];
        r.reason = Some("because".into());
        r.needs_evidence = true;
        publish(&p, &k, r.clone(), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        let got = k.fetch_records(&["v1".to_string()]).await.unwrap();
        assert_eq!(got.len(), 1);
        let g = &got[0];
        assert_eq!((g.title.as_str(), g.rev), ("full", 1));
        assert_eq!(g.topics, vec!["test/topic".to_string()]);
        assert_eq!(g.tags, vec!["code".to_string()]);
        assert_eq!(g.reason.as_deref(), Some("because"));
        assert!(g.needs_evidence);
        assert_eq!(g.links, r.links);
    }

    #[tokio::test]
    async fn topic_members_track_current_versions() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e2", "w1", "b"), vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();
        assert_eq!(p.topic_members("test/topic").unwrap(), vec!["e1", "e2"]);

        // A revision that drops the topic leaves the index.
        let mut r = record("e1", "v2", "a2");
        r.topics = vec!["other/topic".into()];
        let mut c = chunk("e1", "v2", 0);
        c.topics = vec!["other/topic".into()];
        publish(&p, &k, r, vec![c]).await.unwrap();
        assert_eq!(p.topic_members("test/topic").unwrap(), vec!["e2"]);
        assert_eq!(p.topic_members("other/topic").unwrap(), vec!["e1"]);

        // Tombstoned entities leave every topic.
        let mut tomb = record("e2", "w2", "gone");
        tomb.tombstone = true;
        tomb.links = vec![];
        publish(&p, &k, tomb, vec![]).await.unwrap();
        assert!(p.topic_members("test/topic").unwrap().is_empty());
    }

    // M8: IVF index builds, is idempotent, ANN/exact agree on this
    // corpus, and exact mode stays exact after the index exists
    // (brute-force oracle). Also the migration shape: reopening the
    // same Lance dir (old-daemon view) still answers exactly.
    #[tokio::test]
    async fn vector_index_ann_agrees_with_exact_oracle() {
        assert_eq!(AnnMode::parse(Some("on")), AnnMode::Ann);
        assert_eq!(AnnMode::parse(None), AnnMode::Exact);
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        // 320 chunks in 8 direction clusters (IVF training needs rows).
        let mut records = Vec::new();
        let mut chunks = Vec::new();
        for i in 0..320 {
            let e = format!("e{i}");
            let v = format!("v{i}");
            let mut r = record(&e, &v, "t");
            r.rev = 1;
            records.push(r);
            let mut c = chunk(&e, &v, 0);
            let mut dense = unit(i % DIM);
            dense[(i / DIM) % DIM] += 0.01 * ((i % 7) as f32);
            c.dense = Some(dense);
            chunks.push(c);
        }
        k.append_records(&records).await.unwrap();
        k.append_chunks(&chunks).await.unwrap();
        assert!(!k.has_vector_index().await.unwrap());
        let spec = SearchSpec {
            k: 100,
            ..Default::default()
        };
        let exact_before = k.search_chunks_bruteforce(&unit(0), &spec).await.unwrap();
        assert_eq!(exact_before.len(), 100);
        assert!(k.build_vector_index().await.unwrap());
        assert!(k.has_vector_index().await.unwrap());
        assert!(!k.build_vector_index().await.unwrap(), "idempotent");
        // Exact/ANN set equality is asserted at k=40: the axis-0
        // cluster is exactly 40 chunks at distance ~0 and everything
        // else sits at distance 1.0, so the pool boundary is not a
        // tie (at k=100 the boundary cuts a 280-way tie and any scan
        // order is a valid exact answer).
        let spec40 = SearchSpec {
            k: 40,
            ..Default::default()
        };
        let oracle40 = k.search_chunks_bruteforce(&unit(0), &spec40).await.unwrap();
        assert_eq!(oracle40.len(), 40);
        // Exact mode must equal the oracle even though an index
        // exists (bypass_vector_index path, not brute force).
        let exact_after = k
            .search_chunks_with_mode(&unit(0), &spec40, AnnMode::Exact)
            .await
            .unwrap();
        let ids = |hits: &[ChunkHit]| -> std::collections::HashSet<String> {
            hits.iter().map(|h| h.entity_id.clone()).collect()
        };
        assert_eq!(ids(&exact_after), ids(&oracle40));
        // ANN mode explicitly, same non-tie pool; the pruned-partition
        // recall frontier at larger partition counts is measured by
        // the token-audit `scale` harness (10k/50k).
        let ann = k
            .search_chunks_with_mode(&unit(0), &spec40, AnnMode::Ann)
            .await
            .unwrap();
        assert_eq!(ids(&ann), ids(&oracle40));
        let (indexed, unindexed, _parts) = k.vector_index_stats().await.unwrap().unwrap();
        assert_eq!((indexed, unindexed), (320, 0));
        // Rows appended after the build: exact mode finds them
        // immediately (unindexed fragments are scanned flat).
        let mut r_new = record("enew", "vnew", "t");
        r_new.rev = 1;
        let mut c_new = chunk("enew", "vnew", 0);
        c_new.dense = Some(unit(0));
        k.append_records(std::slice::from_ref(&r_new))
            .await
            .unwrap();
        k.append_chunks(std::slice::from_ref(&c_new)).await.unwrap();
        let after_append = k
            .search_chunks_with_mode(&unit(0), &spec, AnnMode::Exact)
            .await
            .unwrap();
        assert!(after_append.iter().any(|h| h.entity_id == "enew"));
        // Rebuild refreshes the index over the grown table.
        assert!(k.rebuild_vector_index().await.unwrap());
        let (indexed, unindexed, _p) = k.vector_index_stats().await.unwrap().unwrap();
        assert_eq!((indexed, unindexed), (321, 0));
        // Reopen (migration/compat): index persists, answers identical.
        drop(k);
        let k2 = Knowledge::open_or_create(&p.lance_dir(), DIM)
            .await
            .unwrap();
        assert!(k2.has_vector_index().await.unwrap());
        let reopened = k2
            .search_chunks_with_mode(&unit(0), &spec40, AnnMode::Exact)
            .await
            .unwrap();
        assert_eq!(reopened.len(), 40);
        assert!(reopened.iter().all(|h| h.distance < 0.1));
    }

    fn unit(axis: usize) -> Vec<f32> {
        let mut v = vec![0.0; DIM];
        v[axis % DIM] = 1.0;
        v
    }

    #[tokio::test]
    async fn heal_completes_pending_hard_forgets() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e2", "w1", "b"), vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();
        publish(&p, &k, record("e3", "x1", "c"), vec![chunk("e3", "x1", 0)])
            .await
            .unwrap();
        let mut tomb = record("e2", "w2", "gone");
        tomb.tombstone = true;
        tomb.reason = Some("retired".into());
        tomb.links = vec![];
        publish(&p, &k, tomb, vec![]).await.unwrap();
        p.add_alias("secret-name", "e1").unwrap();
        p.record_feedback("e1", crate::Outcome::Used, "me", Some("note"))
            .unwrap();

        // e1: intent marked, tombstone never published (crash window).
        // e2: intent marked on a soft tombstone. e4: never published.
        p.mark_hard_forget_because("e1", "leaked").unwrap();
        p.mark_hard_forget("e2").unwrap();
        p.mark_hard_forget("e4").unwrap();
        heal(&p, &k).await.unwrap();

        assert!(p.hard_forgets().unwrap().is_empty());
        for (entity, reason) in [("e1", "leaked"), ("e2", "retired")] {
            let versions = k.entity_versions(entity).await.unwrap();
            assert_eq!(versions.len(), 1, "{entity}");
            let tomb = &versions[0];
            assert!(tomb.is_forgotten(), "{tomb:?}");
            assert_eq!(tomb.reason.as_deref(), Some(reason));
            assert_eq!(
                (tomb.title.as_str(), tomb.body.as_str()),
                ("", ""),
                "{entity}"
            );
            assert!(tomb.topics.is_empty() && tomb.tags.is_empty());
            assert_eq!(tomb.evidence, "[]");
            let shadow = p.resolve(entity).unwrap().unwrap();
            assert!(shadow.tombstoned);
            assert_eq!(shadow.current_version_id, tomb.version_id);
            assert_eq!(
                k.chunk_count(Some(format!("entity_id = '{entity}'")))
                    .await
                    .unwrap(),
                0
            );
        }
        assert!(p.resolve("secret-name").unwrap().is_none());
        assert_eq!(p.utility("e1").unwrap(), 0.0);
        // The entity nobody asked about is untouched.
        assert!(!p.resolve("e3").unwrap().unwrap().tombstoned);
        assert_eq!(k.version_chunk_count("x1").await.unwrap(), 1);
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
    }

    #[tokio::test]
    async fn record_citations_index_as_backlinks_through_publish_rebuild_and_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(
            &p,
            &k,
            record("e1", "v1", "the book"),
            vec![chunk("e1", "v1", 0)],
        )
        .await
        .unwrap();
        // A summary citing a chunk range of e1 (and, twice, the same record
        // — one edge), plus a row, plus non-record evidence that must not
        // index.
        let mut summary = record("e2", "w1", "chapter summary");
        summary.evidence = serde_json::json!([
            { "type": "record", "ref": "b:e1#0-2" },
            { "type": "record", "ref": "b:e1" },
            { "type": "record", "ref": "plan/p:items:7" },
            { "type": "url", "ref": "https://example.com" },
        ])
        .to_string();
        publish(&p, &k, summary, vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();
        let cites = |to: &str| -> Vec<(String, String)> { p.backlinks(to).unwrap() };
        assert_eq!(cites("b:e1"), vec![("e2".to_string(), CITES.to_string())]);
        assert_eq!(
            cites("plan/p:items:7"),
            vec![("e2".to_string(), CITES.to_string())]
        );
        assert!(cites("https://example.com").is_empty());

        // A full rebuild from the records scan derives the same edges.
        let scan = k.scan_version_meta().await.unwrap();
        p.rebuild_indexes(scan, None).unwrap();
        assert_eq!(cites("b:e1"), vec![("e2".to_string(), CITES.to_string())]);

        // A tombstone clears the citing entity's edges.
        let mut tomb = record("e2", "w2", "gone");
        tomb.tombstone = true;
        tomb.links = vec![];
        publish(&p, &k, tomb, vec![]).await.unwrap();
        assert!(cites("b:e1").is_empty());
        assert!(cites("plan/p:items:7").is_empty());
    }

    #[tokio::test]
    async fn heal_rebuilds_indexes_derived_under_an_older_index_format() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        assert_eq!(p.index_format().unwrap(), Some(INDEX_FORMAT));
        publish(
            &p,
            &k,
            record("e1", "v1", "the book"),
            vec![chunk("e1", "v1", 0)],
        )
        .await
        .unwrap();
        let mut summary = record("e2", "w1", "chapter summary");
        summary.evidence = serde_json::json!([{ "type": "record", "ref": "b:e1#0" }]).to_string();
        // An explicit link to a chunk indexes against its record, as a
        // citation does.
        summary.links = vec![("see".into(), "b:e1#1".into())];
        publish(&p, &k, summary, vec![chunk("e2", "w1", 0)])
            .await
            .unwrap();
        let expected = vec![
            ("e2".to_string(), CITES.to_string()),
            ("e2".to_string(), "see".to_string()),
        ];
        assert_eq!(p.backlinks("b:e1").unwrap(), expected);

        // An index built by an older derivation (no `cites` edges) under a
        // Lance-version stamp that still matches: only the format stamp
        // can tell it is stale.
        p.conn()
            .execute_batch(
                "DELETE FROM link_index WHERE rel = 'cites';
                 UPDATE manifest SET value = '1' WHERE key = 'index_format';",
            )
            .unwrap();
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
        heal(&p, &k).await.unwrap();
        assert_eq!(p.backlinks("b:e1").unwrap(), expected);
        assert_eq!(p.index_format().unwrap(), Some(INDEX_FORMAT));
    }

    #[tokio::test]
    async fn pre_nullable_tables_refuse_at_open() {
        let dir = tempfile::tempdir().unwrap();
        let lance = dir.path().join("knowledge.lance");
        let db = lancedb::connect(lance.to_str().unwrap())
            .execute()
            .await
            .unwrap();
        // The pre-step-2 shape: colbert non-nullable.
        let old: Vec<Field> = chunks_schema(DIM)
            .fields()
            .iter()
            .map(|f| {
                if f.name() == "colbert" {
                    f.as_ref().clone().with_nullable(false)
                } else {
                    f.as_ref().clone()
                }
            })
            .collect();
        db.create_empty_table("chunks", Arc::new(Schema::new(old)))
            .execute()
            .await
            .unwrap();
        let err = Knowledge::open_or_create(&lance, DIM).await.unwrap_err();
        assert!(
            matches!(err, StoreError::KnowledgeSchemaBehind { .. }),
            "{err}"
        );

        // A state_index from before the row_ref rename passes the
        // nullable check but lacks the column this build names.
        let dir2 = tempfile::tempdir().unwrap();
        let lance2 = dir2.path().join("knowledge.lance");
        let db2 = lancedb::connect(lance2.to_str().unwrap())
            .execute()
            .await
            .unwrap();
        let renamed: Vec<Field> = state_index_schema(DIM)
            .fields()
            .iter()
            .map(|f| {
                if f.name() == "row_ref" {
                    Field::new("item_ref", DataType::Utf8, false)
                } else {
                    f.as_ref().clone()
                }
            })
            .collect();
        db2.create_empty_table("state_index", Arc::new(Schema::new(renamed)))
            .execute()
            .await
            .unwrap();
        let err = Knowledge::open_or_create(&lance2, DIM).await.unwrap_err();
        assert!(
            matches!(err, StoreError::KnowledgeSchemaBehind { ref detail, .. } if detail.contains("row_ref")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn state_projections_scan_tracks_upserts_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, k) = setup(&dir.path().join("b")).await;
        assert!(k.state_projections().await.unwrap().is_empty());
        let row = |id: i64, hash: &str| StateRow {
            row_ref: format!("items:{id}"),
            text: "t".into(),
            dense: Some(unit(1)),
            colbert: None,
            colbert_tokens: 0,
            description_hash: hash.into(),
            embedded_at: now_ts(),
        };
        k.upsert_state_projection(&row(1, "h1")).await.unwrap();
        k.upsert_state_projection(&row(2, "h2")).await.unwrap();
        k.upsert_state_projection(&row(1, "h1b")).await.unwrap();
        let mut got = k.state_projections().await.unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("items:1".to_string(), "h1b".to_string()),
                ("items:2".to_string(), "h2".to_string())
            ]
        );
        k.delete_state_projection("items:2").await.unwrap();
        assert_eq!(k.state_projections().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn heal_rebuilds_a_stale_shadow_even_when_a_published_intent_survives() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
            .await
            .unwrap();

        // A published version whose indexes were never folded, followed by a
        // publication whose exact-plane commits were lost altogether.
        p.begin_pending("w1", "e2").unwrap();
        k.append_chunks(&[chunk("e2", "w1", 0)]).await.unwrap();
        let mut second = record("e2", "w1", "b");
        second.rev = 1;
        k.append_record(&second).await.unwrap();
        let mut lost = record("e3", "x1", "c");
        lost.rev = 1;
        k.append_record(&lost).await.unwrap();

        heal(&p, &k).await.unwrap();
        assert_eq!(p.resolve("e2").unwrap().unwrap().current_version_id, "w1");
        assert_eq!(
            p.resolve("e3").unwrap().map(|s| s.current_version_id),
            Some("x1".to_string())
        );
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
    }

    /// Drop a publish after `n` polls, for every `n` up to completion: what
    /// reached the records table must be what the indexes name.
    #[tokio::test]
    async fn a_dropped_publish_never_strands_a_committed_version() {
        for polls in 1.. {
            let dir = tempfile::tempdir().unwrap();
            let (p, k) = setup(&dir.path().join("b")).await;
            publish(&p, &k, record("e1", "v1", "a"), vec![chunk("e1", "v1", 0)])
                .await
                .unwrap();

            let mut publishing = Box::pin(publish(
                &p,
                &k,
                record("e1", "v2", "a"),
                vec![chunk("e1", "v2", 0)],
            ));
            let mut finished = false;
            for _ in 0..polls {
                if futures::poll!(publishing.as_mut()).is_ready() {
                    finished = true;
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            drop(publishing);

            // The next write on the same handle.
            publish(&p, &k, record("e2", "w1", "b"), vec![chunk("e2", "w1", 0)])
                .await
                .unwrap();

            let committed = k.entity_versions("e1").await.unwrap().pop().unwrap();
            assert_eq!(
                p.resolve("e1").unwrap().unwrap().current_version_id,
                committed.version_id,
                "dropped after {polls} polls"
            );
            assert!(p.pending_writes().unwrap().is_empty(), "{polls} polls");
            assert_eq!(
                k.version_chunk_count(&committed.version_id).await.unwrap(),
                1,
                "dropped after {polls} polls"
            );
            if finished {
                break;
            }
        }
    }

    /// Files in one directory of one Lance table, or — for `_indices` — the
    /// index directories that still hold one.
    fn table_files(p: &Partition, table: &str, sub: &str) -> usize {
        let dir = p.lance_dir().join(format!("{table}.lance")).join(sub);
        std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|path| {
                    if path.is_dir() {
                        std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some())
                    } else {
                        // `_versions` also holds a small latest-version hint.
                        path.extension().is_none_or(|x| x != "json")
                    }
                })
                .count()
        })
    }

    // Recovery runs while other brains wait, so it leaves the backlog alone;
    // the step the daemon runs after it clears the backlog.
    #[tokio::test]
    async fn a_fragmented_partition_is_compacted_after_recovery_not_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        heal(&p, &k).await.unwrap(); // stamps the empty partition's format
        for i in 0..140 {
            let (entity, version) = (format!("e{i}"), format!("v{i}"));
            let mut row = record(&entity, &version, &entity);
            row.rev = 1;
            k.append_chunks(&[chunk(&entity, &version, 0)])
                .await
                .unwrap();
            k.append_record(&row).await.unwrap();
        }
        heal(&p, &k).await.unwrap();
        assert_eq!(table_files(&p, "records", "data"), 140);

        compact_if_fragmented(&p, &k).await;
        for table in ["records", "chunks"] {
            assert_eq!(table_files(&p, table, "data"), 1, "{table}");
            assert_eq!(table_files(&p, table, "_versions"), 1, "{table}");
        }
        assert_eq!(k.record_count().await.unwrap(), 140);
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
    }

    #[tokio::test]
    async fn maintain_compacts_and_prunes_without_changing_answers() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let vector = |i: usize| {
            let mut v = vec![0.01 * i as f32; DIM];
            v[i % DIM] = 1.0;
            v
        };
        for i in 0..12 {
            // Every revision leaves a deleted chunk behind.
            let entity = format!("e{}", i % 8);
            let version = format!("v{i}");
            let mut c = chunk(&entity, &version, 0);
            c.dense = Some(vector(i));
            publish(&p, &k, record(&entity, &version, &entity), vec![c])
                .await
                .unwrap();
            k.upsert_state_projection(&StateRow {
                row_ref: format!("items:{}", i % 4),
                text: format!("item {i}"),
                dense: Some(vector(i)),
                colbert: None,
                colbert_tokens: 0,
                description_hash: "h".into(),
                embedded_at: now_ts(),
            })
            .await
            .unwrap();
        }
        let spec = SearchSpec {
            k: 20,
            ..Default::default()
        };
        let answers = || async {
            let mut chunks: Vec<(String, String)> = k
                .search_chunks(&vector(1), &spec)
                .await
                .unwrap()
                .into_iter()
                .map(|h| (h.version_id, format!("{:.6}", h.distance)))
                .collect();
            chunks.sort();
            let mut rows = k.state_projections().await.unwrap();
            rows.sort();
            let mut records: Vec<String> = k
                .scan_records()
                .await
                .unwrap()
                .into_iter()
                .map(|r| format!("{r:?}"))
                .collect();
            records.sort();
            (chunks, rows, records)
        };
        let before = answers().await;

        let report = maintain(&p, &k).await.unwrap();
        for (was, is) in [
            (report.before.records, report.after.records),
            (report.before.chunks, report.after.chunks),
            (report.before.state_index, report.after.state_index),
        ] {
            assert!(was.fragments > 1 && was.versions > 1, "{report:?}");
            assert_eq!((is.fragments, is.versions), (1, 1), "{report:?}");
        }
        assert_eq!(k.footprint().await.unwrap(), report.after);
        assert_eq!(answers().await, before);
        assert_eq!(
            p.lance_version().unwrap(),
            Some(k.records_version().await.unwrap())
        );
        // The handles keep writing after the rewrite.
        publish(
            &p,
            &k,
            record("e0", "v99", "e0"),
            vec![chunk("e0", "v99", 0)],
        )
        .await
        .unwrap();
        assert_eq!(p.resolve("e0").unwrap().unwrap().current_version_id, "v99");

        // Indexes already behind the records table stay marked stale.
        p.set_lance_version(0).unwrap();
        maintain(&p, &k).await.unwrap();
        assert_eq!(p.lance_version().unwrap(), Some(0));
        drop((p, k));

        // Offline, recovery runs first and rebuilds them; a partition caught
        // mid-swap by reembed is left alone.
        let brain = dir.path().join("b");
        let report = maintain_at(dir.path(), &brain).await.unwrap();
        assert_eq!(report.after.records.fragments, 1);
        assert_ne!(
            Partition::open(&brain).unwrap().lance_version().unwrap(),
            Some(0)
        );
        std::fs::create_dir(brain.join("knowledge.lance.reembed-old")).unwrap();
        let refused = maintain_at(dir.path(), &brain).await.unwrap_err();
        assert!(refused.to_string().contains("reembed"), "{refused}");
    }

    #[tokio::test]
    async fn hard_forget_retrains_the_dense_index_without_the_removed_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        for i in 0..4 {
            let (entity, version) = (format!("e{i}"), format!("v{i}"));
            let mut c = chunk(&entity, &version, 0);
            let mut vector = vec![0.01; DIM];
            vector[i] = 1.0;
            c.dense = Some(vector);
            publish(&p, &k, record(&entity, &version, &entity), vec![c])
                .await
                .unwrap();
        }
        k.build_vector_index().await.unwrap();
        maintain(&p, &k).await.unwrap(); // the index survives compaction
        assert!(k.has_vector_index().await.unwrap());

        let mut tomb = record("e1", "gone", "e1");
        tomb.tombstone = true;
        let outcome = hard_forget(&p, &k, tomb).await.unwrap();
        assert!(matches!(outcome, HardForget::Removed), "{outcome:?}");

        assert!(k.has_vector_index().await.unwrap());
        // Only the index trained after the delete remains on disk.
        assert_eq!(table_files(&p, "chunks", "_indices"), 1);
        let spec = SearchSpec {
            k: 10,
            ..Default::default()
        };
        let mut found: Vec<String> = k
            .search_chunks(&[0.5; DIM], &spec)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.entity_id)
            .collect();
        found.sort();
        assert_eq!(found, ["e0", "e2", "e3"]);

        // Removing the last vectors leaves nothing to train an index on.
        for entity in ["e0", "e2", "e3"] {
            let mut tomb = record(entity, &format!("gone-{entity}"), entity);
            tomb.tombstone = true;
            let outcome = hard_forget(&p, &k, tomb).await.unwrap();
            assert!(matches!(outcome, HardForget::Removed), "{outcome:?}");
        }
        assert!(!k.has_vector_index().await.unwrap());
        assert_eq!(table_files(&p, "chunks", "_indices"), 0);
        assert!(k
            .search_chunks(&[0.5; DIM], &spec)
            .await
            .unwrap()
            .is_empty());
        assert!(p.hard_forgets().unwrap().is_empty());
    }
}
