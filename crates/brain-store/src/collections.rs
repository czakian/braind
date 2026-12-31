//! Collections (DESIGN-v1 §6): exact state that is not a task — decision
//! registers, environment facts, test matrices. A collection DECLARES its
//! schema up front (repeatable queries need a schema that does not
//! drift); documents are JSON validated against it; declared fields are
//! indexed through SQLite's JSON functions; fields marked `project` are
//! concatenated into the row projection so search can FIND a document —
//! everything else is reachable only by exact query. Items are the first
//! collection in spirit; `items` is reserved.

use chrono::Utc;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Result, StoreError};
use crate::partition::Partition;

/// The reserved ledger collection name.
pub const ITEMS: &str = "items";

/// The reserved bus pointer namespace (state schema v4): an event is
/// `Pointer::Row { collection: "events", key: event_id }`, so no NEW
/// collection may take the name. A pre-v4 partition that ALREADY
/// declared `events` keeps it (see `declare`/`put`): its documents and
/// their pointers are grandfathered, and same-key bus/document
/// collisions refuse in both directions instead of redirecting.
pub const EVENTS: &str = "events";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    String,
    Number,
    Boolean,
    /// Free text: `contains` only, never equality-indexed.
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FieldSpec {
    pub name: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub indexed: bool,
    // Concatenated into the document's row projection (§6).
    /// Include in the think-search projection.
    #[serde(default)]
    pub project: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionSchema {
    pub fields: Vec<FieldSpec>,
}

impl CollectionSchema {
    fn field(&self, name: &str) -> Option<&FieldSpec> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// One filter over a declared field, as [`bind_filter`] renders it.
    /// The value must have the field's declared type: `json_extract` has
    /// no column affinity, so SQLite would compare a mistyped value by
    /// storage class (every number sorts before every text) and answer
    /// with the wrong rows.
    fn bind(&self, f: &Filter) -> Result<(String, Box<dyn rusqlite::ToSql>)> {
        let spec = self
            .field(&f.field)
            .ok_or_else(|| StoreError::UnknownVocab {
                what: "filter field",
                value: f.field.clone(),
                expected: "a declared field of the collection",
            })?;
        let (expected, typed) = match spec.kind {
            FieldKind::String | FieldKind::Text => ("a string", f.value.is_string()),
            FieldKind::Number => ("a number", f.value.is_number()),
            FieldKind::Boolean => ("a boolean", f.value.is_boolean()),
        };
        let textual = matches!(spec.kind, FieldKind::String | FieldKind::Text);
        if f.op == FilterOp::Contains && !textual {
            return Err(invalid_doc(format!(
                "filter on {:?}: the field holds {expected}, and contains applies to strings only",
                spec.name
            )));
        }
        if !typed {
            return Err(invalid_doc(format!(
                "filter on {:?}: expected {expected}, got {}",
                spec.name, f.value
            )));
        }
        bind_filter(&format!("json_extract(body, '$.{}')", spec.name), f)
    }

    fn validate_shape(&self) -> Result<()> {
        if self.fields.is_empty() {
            return Err(invalid_schema("a collection needs at least one field"));
        }
        let mut seen = std::collections::HashSet::new();
        for f in &self.fields {
            if !brain_core::name::valid_segment(&f.name) {
                return Err(invalid_schema(format!(
                    "field name {:?}: expected [a-z0-9][a-z0-9_-]*",
                    f.name
                )));
            }
            if !seen.insert(&f.name) {
                return Err(invalid_schema(format!("duplicate field {:?}", f.name)));
            }
            if f.indexed && f.kind == FieldKind::Text {
                return Err(invalid_schema(format!(
                    "field {:?}: text fields are not indexable (use string)",
                    f.name
                )));
            }
        }
        Ok(())
    }

    /// Validate a document body: an object, no unknown fields, declared
    /// types, required fields present.
    pub fn validate(&self, body: &Value) -> Result<()> {
        let Some(obj) = body.as_object() else {
            return Err(invalid_doc("body must be a JSON object"));
        };
        for (k, v) in obj {
            let Some(f) = self.field(k) else {
                return Err(invalid_doc(format!("unknown field {k:?}")));
            };
            let ok = match f.kind {
                FieldKind::String | FieldKind::Text => v.is_string(),
                FieldKind::Number => v.is_number(),
                FieldKind::Boolean => v.is_boolean(),
            };
            if !ok && !v.is_null() {
                return Err(invalid_doc(format!("field {k:?}: expected {:?}", f.kind)));
            }
        }
        for f in &self.fields {
            if f.required && obj.get(&f.name).is_none_or(Value::is_null) {
                return Err(invalid_doc(format!("missing required field {:?}", f.name)));
            }
        }
        Ok(())
    }

    /// The text search finds this document by: its `project` fields'
    /// string values in declared order, newline-joined. `None` when
    /// nothing projects.
    pub fn projection_text(&self, body: &Value) -> Option<String> {
        let parts: Vec<String> = self
            .fields
            .iter()
            .filter(|f| f.project)
            .filter_map(|f| body.get(&f.name))
            .filter_map(|v| match v {
                Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }
}

fn invalid_schema(msg: impl Into<String>) -> StoreError {
    StoreError::InvalidSchema(msg.into())
}

fn invalid_doc(msg: impl Into<String>) -> StoreError {
    StoreError::InvalidDocument(msg.into())
}

/// A document key is one pointer segment: non-empty, pointer-safe.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 200
        && !key.contains([':', '#', '/'])
        && !key.contains(char::is_whitespace)
        // NUL and other control characters: SQLite would store them, but
        // the Lance projection predicate refuses NUL — an accepted key
        // must work on BOTH planes.
        && !key.contains(char::is_control)
}

fn check_collection_name(name: &str) -> Result<()> {
    if !brain_core::name::valid_segment(name) || name == ITEMS || name == EVENTS {
        return Err(StoreError::UnknownVocab {
            what: "collection",
            value: name.to_string(),
            expected: "a name segment other than the reserved `items` and `events`",
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Document {
    pub collection: String,
    pub key: String,
    pub body: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollectionInfo {
    pub name: String,
    pub description: String,
    pub schema: CollectionSchema,
    pub count: usize,
}

// Closed filter vocabulary for `list` — every op maps to one SQL
// shape over `json_extract`.
/// Filter op: eq|ne|lt|lte|gt|gte|contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    Contains,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    pub field: String,
    pub op: FilterOp,
    pub value: Value,
}

/// One filter as a SQL fragment (` AND <col> <op> ?`) and its bound value.
/// `col` is a trusted expression (a column or a `json_extract` over a
/// validated field name); the value always binds. `contains` is a literal
/// substring: LIKE metacharacters in the value are escaped, so `foo_bar`
/// cannot match `fooXbar`.
fn bind_filter(col: &str, f: &Filter) -> Result<(String, Box<dyn rusqlite::ToSql>)> {
    if f.op == FilterOp::Contains {
        let Value::String(s) = &f.value else {
            return Err(invalid_doc("contains needs a string value"));
        };
        let escaped = s
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        return Ok((
            format!(" AND {col} LIKE ? ESCAPE '\\'"),
            Box::new(format!("%{escaped}%")),
        ));
    }
    let sql_op = match f.op {
        FilterOp::Eq => "=",
        FilterOp::Ne => "<>",
        FilterOp::Lt => "<",
        FilterOp::Lte => "<=",
        FilterOp::Gt => ">",
        FilterOp::Gte => ">=",
        FilterOp::Contains => unreachable!("handled above"),
    };
    let value: Box<dyn rusqlite::ToSql> = match &f.value {
        Value::String(s) => Box::new(s.clone()),
        // Integers bind as i64 (json_extract preserves 64-bit integers;
        // f64 would lose precision > 2^53).
        Value::Number(n) => match n.as_i64() {
            Some(i) => Box::new(i),
            None if n.is_u64() => {
                return Err(invalid_doc(format!(
                    "filter integer {n} for {:?} exceeds SQLite i64::MAX",
                    f.field
                )))
            }
            None => match n.as_f64() {
                Some(fl) if fl.is_finite() => Box::new(fl),
                _ => {
                    return Err(invalid_doc(format!(
                        "unrepresentable filter number {n} for {:?}",
                        f.field
                    )))
                }
            },
        },
        Value::Bool(b) => Box::new(*b as i64),
        other => {
            return Err(invalid_doc(format!(
                "filter value for {:?} must be a scalar, got {other}",
                f.field
            )))
        }
    };
    Ok((format!(" AND {col} {sql_op} ?"), value))
}

/// The ledger's filterable fields (`where` over `items`), each mapped to
/// its column. Volatile and stable fields alike: the exact plane answers.
const ITEM_FILTER_FIELDS: &[&str] = &[
    "id",
    "item_type",
    "title",
    "status",
    "priority",
    "created_at",
    "updated_at",
];

fn default_collection() -> String {
    ITEMS.to_string()
}

// An exact row selection (DESIGN-v1 §8.3, `think {where}`): the ledger
// or one declared collection, filtered with the closed op vocabulary.
// With a text query it narrows the rows the text ranks; alone it is an
// exact query in envelope clothing, newest first.
/// Row selection over the ledger or a collection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RowQuery {
    /// `items` (ledger, default) or a declared collection.
    #[serde(default = "default_collection")]
    pub collection: String,
    /// All must match (ledger or declared fields).
    #[serde(default)]
    pub filters: Vec<Filter>,
    /// Ledger only: open, deps done.
    #[serde(default)]
    pub ready: bool,
}

/// One row a [`RowQuery`] selected: its `<collection>:<key>` reference
/// and the timestamp recency orders by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowMatch {
    pub row_ref: String,
    pub updated_at: String,
}

impl Partition {
    /// The rows a selection matches in this partition, newest first (ties
    /// by key), at most `limit` (`None`: all of them). `Ok(None)` when the
    /// collection is not declared here — a merged space may hold it in
    /// some brains only. Unknown fields and vocabulary refuse.
    pub fn select_rows(&self, q: &RowQuery, limit: Option<usize>) -> Result<Option<Vec<RowMatch>>> {
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut sql;
        if q.collection == ITEMS {
            sql = "SELECT 'items:' || i.id, i.updated_at FROM items i WHERE 1=1".to_string();
            for f in &q.filters {
                if !ITEM_FILTER_FIELDS.contains(&f.field.as_str()) {
                    return Err(StoreError::UnknownVocab {
                        what: "ledger filter field",
                        value: f.field.clone(),
                        expected:
                            "id | item_type | title | status | priority | created_at | updated_at",
                    });
                }
                if f.field == "status" && matches!(f.op, FilterOp::Eq | FilterOp::Ne) {
                    if let Value::String(st) = &f.value {
                        crate::ledger::check_status(st)?;
                    }
                }
                let (clause, value) = bind_filter(&format!("i.{}", f.field), f)?;
                sql.push_str(&clause);
                args.push(value);
            }
            if q.ready {
                sql.push_str(crate::ledger::FRONTIER_CLAUSE);
            }
            sql.push_str(" ORDER BY i.updated_at DESC, i.id DESC LIMIT ?");
        } else {
            if q.ready {
                return Err(invalid_doc("ready applies to the ledger (items) only"));
            }
            let Some((schema, _)) = self.collections().schema(&q.collection)? else {
                return Ok(None);
            };
            sql = "SELECT collection || ':' || key, updated_at FROM documents WHERE collection = ?"
                .to_string();
            args.push(Box::new(q.collection.clone()));
            for f in &q.filters {
                let (clause, value) = schema.bind(f)?;
                sql.push_str(&clause);
                args.push(value);
            }
            sql.push_str(" ORDER BY updated_at DESC, key DESC LIMIT ?");
        }
        // SQLite reads a negative LIMIT as "no limit".
        args.push(Box::new(
            limit.map_or(-1, |l| i64::try_from(l.max(1)).unwrap_or(i64::MAX)),
        ));
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            |r| {
                Ok(RowMatch {
                    row_ref: r.get(0)?,
                    updated_at: r.get(1)?,
                })
            },
        )?;
        Ok(Some(rows.collect::<rusqlite::Result<_>>()?))
    }
}

/// The exact-plane collections of one partition.
pub struct Collections<'a> {
    p: &'a Partition,
}

impl Partition {
    pub fn collections(&self) -> Collections<'_> {
        Collections { p: self }
    }
}

fn row_to_doc(r: &rusqlite::Row<'_>) -> rusqlite::Result<Document> {
    let body: String = r.get(2)?;
    let parsed: Value = serde_json::from_str(&body).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Document {
        collection: r.get(0)?,
        key: r.get(1)?,
        body: parsed,
        created_at: r.get(3)?,
        updated_at: r.get(4)?,
    })
}

const DOC_COLS: &str = "collection, key, body, created_at, updated_at";

impl Collections<'_> {
    /// Declare a collection: schema, description, and one expression
    /// index per `indexed` field. Refuses a name already declared — a
    /// schema is not edited in place (declare a new one; migrate by
    /// copy).
    pub fn declare(&self, name: &str, schema: &CollectionSchema, description: &str) -> Result<()> {
        // Segment validity first; the RESERVED check runs after the
        // existence check below, so a pre-v4 `events` declaration is
        // grandfathered as AlreadyExists — never re-declared over, and
        // never silently redirected to the bus.
        if !brain_core::name::valid_segment(name) {
            return Err(StoreError::UnknownVocab {
                what: "collection",
                value: name.to_string(),
                expected: "a name segment other than the reserved `items` and `events`",
            });
        }
        schema.validate_shape()?;
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT name FROM collections WHERE name = ?1",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(StoreError::AlreadyExists(format!("collection {name}")));
        }
        check_collection_name(name)?;
        tx.execute(
            "INSERT INTO collections (name, schema, description, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                name,
                serde_json::to_string(schema).map_err(|e| invalid_schema(e.to_string()))?,
                description,
                Utc::now().to_rfc3339()
            ],
        )?;
        for f in schema.fields.iter().filter(|f| f.indexed) {
            // Names are validated segments: safe to inline.
            // Length-prefixed so `a_b`/`c` and `a`/`b_c` never collide.
            tx.execute_batch(&format!(
                "CREATE INDEX IF NOT EXISTS \"idx_documents_{n}_{name}_{field}\"
                 ON documents (collection, json_extract(body, '$.{field}'))
                 WHERE collection = '{name}';",
                n = name.len(),
                field = f.name
            ))?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn schema(&self, name: &str) -> Result<Option<(CollectionSchema, String)>> {
        let conn = self.p.conn();
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT schema, description FROM collections WHERE name = ?1",
                params![name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(s, d)| {
            serde_json::from_str::<CollectionSchema>(&s)
                .map(|schema| (schema, d))
                .map_err(|e| invalid_schema(format!("stored schema for {name:?}: {e}")))
        })
        .transpose()
    }

    fn require_schema(&self, name: &str) -> Result<CollectionSchema> {
        self.schema(name)?
            .map(|(s, _)| s)
            .ok_or_else(|| StoreError::UnknownCollection(name.to_string()))
    }

    pub fn list_collections(&self) -> Result<Vec<CollectionInfo>> {
        let conn = self.p.conn();
        let mut stmt = conn.prepare(
            "SELECT c.name, c.description, c.schema,
                    (SELECT COUNT(*) FROM documents d WHERE d.collection = c.name)
             FROM collections c ORDER BY c.name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        rows.map(|r| {
            let (name, description, schema, count) = r?;
            Ok(CollectionInfo {
                schema: serde_json::from_str(&schema)
                    .map_err(|e| invalid_schema(format!("stored schema for {name:?}: {e}")))?,
                name,
                description,
                count: count as usize,
            })
        })
        .collect()
    }

    /// Upsert one document, validated against the declared schema.
    pub fn put(&self, collection: &str, key: &str, body: Value) -> Result<Document> {
        if !valid_key(key) {
            return Err(invalid_doc(format!(
                "key {key:?}: non-empty, no whitespace, none of : # /"
            )));
        }
        let schema = self.require_schema(collection)?;
        schema.validate(&body)?;
        self.p.check_writable()?;
        let now = Utc::now().to_rfc3339();
        let text = serde_json::to_string(&body).map_err(|e| invalid_doc(e.to_string()))?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Grandfathered `events` collections (declared pre-v4) share a
        // pointer namespace with the bus: a document may never take a
        // live-or-archived event's key (the bus refuses the mirror).
        // A successful legacy put CLAIMS the key durably in
        // `bus_legacy_keys` (seeded at migration from the then-present
        // documents): the citation spelling belongs to the document
        // side forever, even across deletion, while recreating the
        // document under its own claimed key stays allowed.
        if collection == EVENTS {
            if let Ok(canon) = crate::bus::canonical_event_id(key) {
                let bus_row: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM bus_events WHERE event_id = ?1 \
                         UNION ALL SELECT 1 FROM bus_events_archive WHERE event_id = ?1 LIMIT 1",
                        params![canon],
                        |r| r.get(0),
                    )
                    .optional()?;
                if bus_row.is_some() {
                    return Err(StoreError::AlreadyExists(format!(
                        "bus event {canon} (the event log holds this pointer)"
                    )));
                }
            }
            tx.execute(
                "INSERT OR IGNORE INTO bus_legacy_keys (key) VALUES (?1)",
                params![key],
            )?;
        }
        tx.execute(
            "INSERT INTO documents (collection, key, body, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(collection, key) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
            params![collection, key, text, now],
        )?;
        let doc = tx.query_row(
            &format!("SELECT {DOC_COLS} FROM documents WHERE collection = ?1 AND key = ?2"),
            params![collection, key],
            row_to_doc,
        )?;
        tx.commit()?;
        Ok(doc)
    }

    pub fn get(&self, collection: &str, key: &str) -> Result<Option<Document>> {
        let conn = self.p.conn();
        Ok(conn
            .query_row(
                &format!("SELECT {DOC_COLS} FROM documents WHERE collection = ?1 AND key = ?2"),
                params![collection, key],
                row_to_doc,
            )
            .optional()?)
    }

    /// Delete one document. Deliberately does NOT touch
    /// `bus_legacy_keys`: deleting a grandfathered `events` document
    /// removes the row, never its pointer ownership.
    pub fn delete(&self, collection: &str, key: &str) -> Result<bool> {
        self.p.check_writable()?;
        let conn = self.p.conn();
        let n = conn.execute(
            "DELETE FROM documents WHERE collection = ?1 AND key = ?2",
            params![collection, key],
        )?;
        Ok(n > 0)
    }

    /// Filtered listing over declared fields (closed op vocabulary), by
    /// key order, capped.
    pub fn list(
        &self,
        collection: &str,
        filters: &[Filter],
        limit: usize,
    ) -> Result<Vec<Document>> {
        let schema = self.require_schema(collection)?;
        let mut sql = format!("SELECT {DOC_COLS} FROM documents WHERE collection = ?");
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(collection.to_string())];
        for f in filters {
            let (clause, value) = schema.bind(f)?;
            sql.push_str(&clause);
            args.push(value);
        }
        sql.push_str(" ORDER BY key LIMIT ?");
        args.push(Box::new(limit.max(1) as i64));
        let conn = self.p.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_doc,
        )?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// `(row_ref, text)` for every document whose collection projects
    /// fields — the reconcile's want-list for documents (§6).
    pub fn projection_texts(&self) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for info in self.list_collections()? {
            if !info.schema.fields.iter().any(|f| f.project) {
                continue;
            }
            let conn = self.p.conn();
            let mut stmt = conn.prepare(&format!(
                "SELECT {DOC_COLS} FROM documents WHERE collection = ?1 ORDER BY key"
            ))?;
            let docs: Vec<Document> = stmt
                .query_map(params![info.name], row_to_doc)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for d in docs {
                if let Some(text) = info.schema.projection_text(&d.body) {
                    out.push((format!("{}:{}", d.collection, d.key), text));
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Manifest;
    use brain_core::{BrainName, HostOrigin};
    use serde_json::json;

    fn partition() -> (tempfile::TempDir, Partition) {
        let dir = tempfile::tempdir().unwrap();
        let m = Manifest {
            brain: BrainName::parse("plan/b").unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "m".into(),
            model_revision: "r".into(),
            model_dim: 8,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        };
        let p = Partition::create(&dir.path().join("b"), &m).unwrap();
        (dir, p)
    }

    fn decisions() -> CollectionSchema {
        serde_json::from_value(json!({ "fields": [
            { "name": "title", "kind": "string", "required": true, "project": true },
            { "name": "rationale", "kind": "text", "project": true },
            { "name": "status", "kind": "string", "indexed": true },
            { "name": "priority", "kind": "number", "indexed": true },
            { "name": "final", "kind": "boolean" },
        ]}))
        .unwrap()
    }

    #[test]
    fn row_selections_filter_both_exact_surfaces_newest_first() {
        let (_d, p) = partition();
        let f = |field: &str, op: FilterOp, value: Value| Filter {
            field: field.into(),
            op,
            value,
        };
        let refs = |q: &RowQuery| -> Vec<String> {
            p.select_rows(q, Some(10))
                .unwrap()
                .unwrap()
                .into_iter()
                .map(|m| m.row_ref)
                .collect()
        };
        let add = |title: &str, priority: i64, requires: Vec<i64>| {
            p.ledger()
                .add(
                    &crate::ledger::NewItem {
                        item_type: "task".into(),
                        title: title.into(),
                        priority,
                        requires,
                        ..Default::default()
                    },
                    "t",
                )
                .unwrap()
                .id
        };
        let a = add("wire format", 1, vec![]);
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = add("lance schema", 5, vec![a]);
        // Newest first; the ledger is the default collection.
        let all = RowQuery {
            collection: ITEMS.into(),
            filters: vec![],
            ready: false,
        };
        assert_eq!(refs(&all), [format!("items:{b}"), format!("items:{a}")]);
        let high = RowQuery {
            filters: vec![f("priority", FilterOp::Gt, json!(2))],
            ..all.clone()
        };
        assert_eq!(refs(&high), [format!("items:{b}")]);
        // The frontier: b waits on a.
        let ready = RowQuery {
            ready: true,
            ..all.clone()
        };
        assert_eq!(refs(&ready), [format!("items:{a}")]);
        // Closed vocabulary: unknown ledger fields and statuses refuse.
        for bad in [
            f("description", FilterOp::Eq, json!("x")),
            f("status", FilterOp::Eq, json!("finished")),
        ] {
            let q = RowQuery {
                filters: vec![bad],
                ..all.clone()
            };
            assert!(p.select_rows(&q, Some(10)).is_err());
        }
        // A literal-substring contains over the title.
        let wire = RowQuery {
            filters: vec![f("title", FilterOp::Contains, json!("wire"))],
            ..all.clone()
        };
        assert_eq!(refs(&wire), [format!("items:{a}")]);

        // Collections: declared fields only; undeclared → None.
        let undeclared = RowQuery {
            collection: "decisions".into(),
            filters: vec![],
            ready: false,
        };
        assert_eq!(p.select_rows(&undeclared, Some(10)).unwrap(), None);
        let c = p.collections();
        c.declare("decisions", &decisions(), "").unwrap();
        c.put(
            "decisions",
            "adr-1",
            json!({ "title": "x", "status": "accepted" }),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        c.put(
            "decisions",
            "adr-2",
            json!({ "title": "y", "status": "proposed" }),
        )
        .unwrap();
        assert_eq!(refs(&undeclared), ["decisions:adr-2", "decisions:adr-1"]);
        let accepted = RowQuery {
            filters: vec![f("status", FilterOp::Eq, json!("accepted"))],
            ..undeclared.clone()
        };
        assert_eq!(refs(&accepted), ["decisions:adr-1"]);
        let unknown = RowQuery {
            filters: vec![f("owner", FilterOp::Eq, json!("x"))],
            ..undeclared.clone()
        };
        assert!(p.select_rows(&unknown, Some(10)).is_err());
        let ready_doc = RowQuery {
            ready: true,
            ..undeclared
        };
        assert!(p.select_rows(&ready_doc, Some(10)).is_err());
    }

    #[test]
    fn declare_put_get_list_with_filters_and_projection() {
        let (_d, p) = partition();
        let c = p.collections();
        c.declare("decisions", &decisions(), "architecture decisions")
            .unwrap();
        let again = c.declare("decisions", &decisions(), "").unwrap_err();
        assert!(matches!(again, StoreError::AlreadyExists(_)), "{again}");

        c.put("decisions", "adr-1", json!({ "title": "use sqlite", "rationale": "exact state", "status": "accepted", "priority": 2 })).unwrap();
        c.put(
            "decisions",
            "adr-2",
            json!({ "title": "use lance", "status": "proposed", "priority": 5 }),
        )
        .unwrap();
        let doc = c.get("decisions", "adr-1").unwrap().unwrap();
        assert_eq!(doc.body["status"], "accepted");

        // Upsert keeps created_at, bumps the body.
        c.put(
            "decisions",
            "adr-1",
            json!({ "title": "use sqlite", "status": "final", "priority": 2, "final": true }),
        )
        .unwrap();
        let doc2 = c.get("decisions", "adr-1").unwrap().unwrap();
        assert_eq!(doc2.created_at, doc.created_at);
        assert_eq!(doc2.body["final"], true);

        let f = |field: &str, op: FilterOp, value: Value| Filter {
            field: field.into(),
            op,
            value,
        };
        let hi = c
            .list("decisions", &[f("priority", FilterOp::Gte, json!(3))], 10)
            .unwrap();
        assert_eq!(
            hi.iter().map(|d| d.key.as_str()).collect::<Vec<_>>(),
            ["adr-2"]
        );
        let fin = c
            .list(
                "decisions",
                &[f("status", FilterOp::Eq, json!("final"))],
                10,
            )
            .unwrap();
        assert_eq!(fin[0].key, "adr-1");
        let like = c
            .list(
                "decisions",
                &[f("title", FilterOp::Contains, json!("lance"))],
                10,
            )
            .unwrap();
        assert_eq!(like[0].key, "adr-2");
        assert_eq!(c.list("decisions", &[], 1).unwrap().len(), 1, "limit caps");

        // Projection texts: only project fields, only documents with any.
        let texts = c.projection_texts().unwrap();
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0].0, "decisions:adr-1");
        assert_eq!(texts[0].1, "use sqlite");
        assert_eq!(c.list_collections().unwrap()[0].count, 2);

        assert!(c.delete("decisions", "adr-2").unwrap());
        assert!(!c.delete("decisions", "adr-2").unwrap());
    }

    #[test]
    fn mistyped_filter_values_refuse_on_list_and_row_selection() {
        let (_d, p) = partition();
        let c = p.collections();
        c.declare("decisions", &decisions(), "").unwrap();
        c.put(
            "decisions",
            "one",
            json!({ "title": "5", "rationale": "because", "priority": 5, "final": true }),
        )
        .unwrap();
        let f = |field: &str, op: FilterOp, value: Value| Filter {
            field: field.into(),
            op,
            value,
        };
        // (field, op, mistyped value, expected type named by the refusal)
        let cases = [
            ("priority", FilterOp::Gte, json!("3"), "a number"),
            ("priority", FilterOp::Lt, json!("3"), "a number"),
            ("priority", FilterOp::Eq, json!(true), "a number"),
            ("priority", FilterOp::Contains, json!("5"), "a number"),
            ("final", FilterOp::Eq, json!("true"), "a boolean"),
            ("final", FilterOp::Ne, json!(1), "a boolean"),
            ("title", FilterOp::Eq, json!(5), "a string"),
            ("title", FilterOp::Gt, json!(false), "a string"),
            ("rationale", FilterOp::Eq, json!(1), "a string"),
        ];
        for (field, op, value, expected) in cases {
            let filter = f(field, op, value);
            let listed = c.list("decisions", std::slice::from_ref(&filter), 10);
            let selected = p.select_rows(
                &RowQuery {
                    collection: "decisions".into(),
                    filters: vec![filter.clone()],
                    ready: false,
                },
                Some(10),
            );
            for err in [listed.map(drop), selected.map(drop)] {
                let Err(StoreError::InvalidDocument(msg)) = err else {
                    panic!("{filter:?} must refuse, got {err:?}");
                };
                assert!(msg.contains(&format!("{field:?}")), "{msg}");
                assert!(msg.contains(expected), "{msg}");
            }
        }
        // Correctly typed values answer.
        for filter in [
            f("priority", FilterOp::Gte, json!(3)),
            f("priority", FilterOp::Lt, json!(5.5)),
            f("final", FilterOp::Eq, json!(true)),
            f("title", FilterOp::Eq, json!("5")),
            f("rationale", FilterOp::Contains, json!("caus")),
        ] {
            let listed = c
                .list("decisions", std::slice::from_ref(&filter), 10)
                .unwrap();
            assert_eq!(listed.len(), 1, "{filter:?}");
        }
    }

    #[test]
    fn filters_are_literal_and_precise_and_index_names_never_collide() {
        let (_d, p) = partition();
        let c = p.collections();
        let schema: CollectionSchema = serde_json::from_value(json!({ "fields": [
            { "name": "name", "kind": "string", "indexed": true },
            { "name": "big", "kind": "number", "indexed": true },
        ]}))
        .unwrap();
        c.declare("a_b", &schema, "").unwrap();
        c.put(
            "a_b",
            "1",
            json!({ "name": "foo_bar", "big": 9007199254740993_i64 }),
        )
        .unwrap();
        c.put(
            "a_b",
            "2",
            json!({ "name": "fooXbar", "big": 9007199254740992_i64 }),
        )
        .unwrap();
        c.put("a_b", "3", json!({ "name": "100%", "big": 1 }))
            .unwrap();
        let f = |field: &str, op: FilterOp, value: Value| Filter {
            field: field.into(),
            op,
            value,
        };
        let keys = |docs: Vec<Document>| docs.into_iter().map(|d| d.key).collect::<Vec<_>>();
        // `_` and `%` are literal in contains.
        assert_eq!(
            keys(
                c.list(
                    "a_b",
                    &[f("name", FilterOp::Contains, json!("foo_bar"))],
                    10
                )
                .unwrap()
            ),
            ["1"]
        );
        assert_eq!(
            keys(
                c.list("a_b", &[f("name", FilterOp::Contains, json!("%"))], 10)
                    .unwrap()
            ),
            ["3"]
        );
        // Integers above 2^53 compare exactly.
        assert_eq!(
            keys(
                c.list(
                    "a_b",
                    &[f("big", FilterOp::Eq, json!(9007199254740993_i64))],
                    10
                )
                .unwrap()
            ),
            ["1"]
        );
        assert_eq!(
            keys(
                c.list(
                    "a_b",
                    &[f("big", FilterOp::Eq, json!(9007199254740992_i64))],
                    10
                )
                .unwrap()
            ),
            ["2"]
        );
        // `a_b`/`c` vs `a`/`b_c`: both indexes exist.
        let schema2: CollectionSchema = serde_json::from_value(json!({ "fields": [
            { "name": "b_c", "kind": "string", "indexed": true },
        ]}))
        .unwrap();
        c.declare("a", &schema2, "").unwrap();
        let schema3: CollectionSchema = serde_json::from_value(json!({ "fields": [
            { "name": "c", "kind": "string", "indexed": true },
        ]}))
        .unwrap();
        c.declare("a_b_x", &schema3, "").unwrap();
        let r = p
            .query(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_documents_%' ORDER BY name",
                &[],
                50,
                std::time::Duration::from_secs(5),
            )
            .unwrap();
        let names: Vec<String> = r
            .rows
            .iter()
            .map(|r| r[0].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names.len(), 4, "{names:?}");
        assert!(names.contains(&"idx_documents_1_a_b_c".to_string()));
        assert!(names.contains(&"idx_documents_5_a_b_x_c".to_string()));
    }

    #[test]
    fn schemas_and_documents_are_validated_loudly() {
        let (_d, p) = partition();
        let c = p.collections();
        for (name, schema) in [
            (
                "items",
                json!({ "fields": [{ "name": "x", "kind": "string" }] }),
            ),
            (
                "Bad Name",
                json!({ "fields": [{ "name": "x", "kind": "string" }] }),
            ),
            ("empty", json!({ "fields": [] })),
            (
                "dup",
                json!({ "fields": [{ "name": "x", "kind": "string" }, { "name": "x", "kind": "number" }] }),
            ),
            (
                "textidx",
                json!({ "fields": [{ "name": "x", "kind": "text", "indexed": true }] }),
            ),
        ] {
            let schema: std::result::Result<CollectionSchema, _> = serde_json::from_value(schema);
            let err = match schema {
                Ok(s) => c.declare(name, &s, "").unwrap_err(),
                Err(e) => StoreError::InvalidSchema(e.to_string()),
            };
            assert!(
                matches!(
                    err,
                    StoreError::InvalidSchema(_) | StoreError::UnknownVocab { .. }
                ),
                "{name}: {err}"
            );
        }
        assert!(serde_json::from_value::<CollectionSchema>(
            json!({ "fields": [{ "name": "x", "kind": "string", "bogus": 1 }] })
        )
        .is_err());

        c.declare("facts", &decisions(), "").unwrap();
        for (key, body) in [
            ("k", json!("not an object")),
            ("k", json!({ "title": "t", "nope": 1 })),
            ("k", json!({ "title": 42 })),
            ("k", json!({ "priority": 1 })),
            ("bad key", json!({ "title": "t" })),
            ("a\u{0}b", json!({ "title": "t" })),
            ("tab\u{1}x", json!({ "title": "t" })),
            ("a:b", json!({ "title": "t" })),
        ] {
            let err = c.put("facts", key, body).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidDocument(_)),
                "{key}: {err}"
            );
        }
        let err = c.put("nothere", "k", json!({ "title": "t" })).unwrap_err();
        assert!(matches!(err, StoreError::UnknownCollection(_)), "{err}");
        let err = c
            .list(
                "facts",
                &[Filter {
                    field: "zzz".into(),
                    op: FilterOp::Eq,
                    value: json!(1),
                }],
                5,
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
    }

    #[test]
    fn projection_texts_propagates_corrupt_document_json() {
        let (_d, p) = partition();
        let unindexed: CollectionSchema = serde_json::from_value(json!({
            "fields": [{ "name": "title", "kind": "string", "required": true, "project": true }]
        }))
        .unwrap();
        p.collections().declare("facts", &unindexed, "").unwrap();
        p.collections()
            .put("facts", "good", json!({ "title": "healthy row" }))
            .unwrap();
        p.collections()
            .put("facts", "bad", json!({ "title": "to corrupt" }))
            .unwrap();
        p.conn()
            .execute(
                "UPDATE documents SET body = '{broken-json' WHERE collection = 'facts' AND key = 'bad'",
                [],
            )
            .unwrap();
        assert!(p.collections().get("facts", "bad").is_err());
        assert!(
            p.collections().projection_texts().is_err(),
            "corrupt JSON must propagate rather than silently dropping projected rows"
        );
    }
}
