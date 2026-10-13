//! state + query — the exact plane beyond the ledger (DESIGN-v1 §6, §8.2).
//!
//! `state` is the closed-vocabulary write surface for declared-schema
//! collections; `query` is the read-only `SELECT` surface over a whole
//! partition's `state.sqlite`. Writes go only through `plan` and `state`,
//! so status vocabularies, schemas, and projections keep holding; reads
//! can take any shape `query` allows.

use brain_store::{CollectionSchema, Filter};

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "state",
            "Collections: exact state that is not a task (decision registers, environment facts, test matrices). declare a schema once (its view descriptor is generated, so think finds the collection); put/get/delete documents by key; list with closed filters; collections lists what exists. Fields marked project are searchable through think.",
            StateArgs,
            state
        ),
        tool!(
            "query",
            "Read-only SQL over one brain's exact plane (items, item_deps, item_events, item_refs, collections, documents — JSON bodies via json_extract). SELECT only, refused otherwise; time-limited and capped: rows, 64 columns, 1 MiB per value, 4 MiB per result, LIKE/GLOB patterns of 128 bytes. instr, replace, trim, unhex and json_patch are refused (their cost multiplies argument sizes).",
            QueryArgs,
            query
        ),
    ]
}

// ── state ───────────────────────────────────────────────────────────────

/// Documents returned by `list` when no limit is given, and the most a
/// caller may ask for.
const LIST_DEFAULT: usize = 50;
const LIST_MAX: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum StateOp {
    /// Create a collection with its schema (once; schemas are not edited in place).
    Declare,
    /// Upsert one document, validated against the schema.
    Put,
    /// Read one document by key.
    Get,
    /// Remove one document by key.
    Delete,
    /// Documents of a collection, filtered on declared fields, by key order.
    List,
    /// Every collection in the brain with its schema and document count.
    Collections,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StateArgs {
    /// The brain holding the collection.
    brain: String,
    /// The operation.
    op: StateOp,
    #[serde(default)]
    /// The collection (every op but `collections`).
    collection: Option<String>,
    #[serde(default)]
    /// declare: the field schema.
    schema: Option<CollectionSchema>,
    #[serde(default)]
    /// declare: what the collection holds (prose; it is what a reader sees in `collections`).
    description: Option<String>,
    #[serde(default)]
    /// put / get / delete: the document key (no whitespace, control characters, or : # /).
    key: Option<String>,
    #[serde(default)]
    /// put: the document, a JSON object matching the schema.
    body: Option<Value>,
    #[serde(default)]
    /// list: filters over declared fields, all of which must match.
    r#where: Vec<Filter>,
    #[serde(default)]
    /// list: page size (default 50, max 500).
    limit: Option<usize>,
}

fn need<T>(v: Option<T>, what: &str, op: StateOp) -> Result<T> {
    v.ok_or_else(|| refuse(format!("state {op:?} requires {what}").to_lowercase()))
}

fn doc_json(brain: &BrainName, doc: &brain_store::Document) -> Value {
    let mut v = serde_json::to_value(doc).unwrap_or(Value::Null);
    v["ref"] = json!(Pointer::row(brain.clone(), &doc.collection, &doc.key).to_string());
    v
}

pub async fn state(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: StateArgs = parse_args(args)?;
    let name = parse_name(state, &a.brain)?;
    let brain = state.brain(&name).await?;
    let collections = brain.partition.collections();
    if a.op == StateOp::Collections {
        return Ok(json!({ "collections": collections.list_collections()? }));
    }
    let collection = need(a.collection, "collection", a.op)?;
    match a.op {
        StateOp::Declare => {
            let schema = need(a.schema, "schema", a.op)?;
            let description = a.description.unwrap_or_default();
            let _guard = brain.write_lock().await;
            collections.declare(&collection, &schema, &description)?;
            // The collection's view descriptor (§8.3) lands with it, so
            // search can route a question to it from the first document.
            let descriptor = super::descriptors::describe_collection(
                state,
                &brain,
                &collection,
                &schema,
                &description,
            )
            .await;
            Ok(json!({
                "collection": collection,
                "description": description,
                "schema": schema,
                "descriptor": descriptor,
            }))
        }
        StateOp::Put => {
            let key = need(a.key, "key", a.op)?;
            let body = need(a.body, "body", a.op)?;
            // Document write + projection are ONE unit under the brain's
            // write lock, exactly as ledger writes are (§6).
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let doc = collections.put(&collection, &key, body)?;
            let (schema, _) = collections
                .schema(&collection)?
                .ok_or_else(|| refuse(format!("collection {collection:?} vanished")))?;
            let text = schema.projection_text(&doc.body);
            let row_ref = format!("{collection}:{key}");
            let projection = project_deferred(state, &brain, &row_ref, text.as_deref()).await;
            let mut v = doc_json(&name, &doc);
            v["projection"] = json!(projection);
            Ok(v)
        }
        StateOp::Get => {
            let key = need(a.key, "key", a.op)?;
            if collections.schema(&collection)?.is_none() {
                return Err(StoreError::UnknownCollection(collection).into());
            }
            let doc = collections
                .get(&collection, &key)?
                .ok_or_else(|| refuse(format!("no document {collection}:{key} in {name}")))?;
            Ok(doc_json(&name, &doc))
        }
        StateOp::Delete => {
            let key = need(a.key, "key", a.op)?;
            if collections.schema(&collection)?.is_none() {
                return Err(StoreError::UnknownCollection(collection).into());
            }
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let deleted = collections.delete(&collection, &key)?;
            // The projection drop is idempotent and runs even when the row
            // was already gone: a retry after a deferred drop must still
            // repair the index, not report a projection it never removed.
            let row_ref = format!("{collection}:{key}");
            let projection = project_deferred(state, &brain, &row_ref, None).await;
            Ok(json!({
                "ref": Pointer::row(name.clone(), &collection, &key).to_string(),
                "deleted": deleted,
                "projection": projection,
            }))
        }
        StateOp::List => {
            let limit = a.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
            // One extra row tells a full page from a truncated one.
            let mut docs = collections.list(&collection, &a.r#where, limit + 1)?;
            let truncated = docs.len() > limit;
            docs.truncate(limit);
            Ok(json!({
                "collection": collection,
                "documents": docs.iter().map(|d| doc_json(&name, d)).collect::<Vec<_>>(),
                "truncated": truncated,
            }))
        }
        StateOp::Collections => unreachable!("handled above"),
    }
}

// ── query ───────────────────────────────────────────────────────────────

/// Wall-clock budget for one read-only query.
const QUERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const QUERY_DEFAULT_ROWS: usize = 100;
const QUERY_MAX_ROWS: usize = 1000;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct QueryArgs {
    /// The brain whose state.sqlite to read.
    brain: String,
    /// One SELECT statement; ?1, ?2, … bind `params` in order.
    sql: String,
    #[serde(default)]
    /// Positional scalar parameters (string, number, boolean, null).
    params: Vec<Value>,
    #[serde(default)]
    /// Row cap (default 100, max 1000); `truncated` reports more rows existed.
    limit: Option<usize>,
}

pub async fn query(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: QueryArgs = parse_args(args)?;
    let name = parse_name(state, &a.brain)?;
    let brain = state.brain(&name).await?;
    let limit = a
        .limit
        .unwrap_or(QUERY_DEFAULT_ROWS)
        .clamp(1, QUERY_MAX_ROWS);
    // A caller-shaped query can run up to the timeout: keep it off the
    // async workers so it cannot stall every other session meanwhile.
    let result = tokio::task::spawn_blocking(move || {
        brain
            .partition
            .query(&a.sql, &a.params, limit, QUERY_TIMEOUT)
    })
    .await
    .map_err(|e| refuse(format!("query task failed: {e}")))??;
    let mut v = serde_json::to_value(&result).map_err(|e| refuse(e.to_string()))?;
    v["brain"] = json!(name);
    Ok(v)
}
