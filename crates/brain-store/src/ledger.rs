//! The ledger (DESIGN-v1 §6): exact operational state — items, the
//! dependency DAG, append-only events, and the task↔artifact refs that
//! wire code to the task deterministically. Readiness is DERIVED (deps
//! done), never stored.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::bus::{insert_outbox_tx, validate_emit, OutboxEmit};
use crate::error::{Result, StoreError};
use crate::partition::Partition;

pub const STATUSES: &[&str] = &["open", "in_progress", "blocked", "done", "dropped"];
pub const REF_TYPES: &[&str] = &["commit", "record", "file"];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    pub id: i64,
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: i64,
    /// JSON escape hatch until a field earns a column. Stored as text,
    /// SERIALIZED as the JSON value it holds (never a double-encoded
    /// string) — a row that somehow holds non-JSON degrades to a string.
    #[serde(serialize_with = "json_text")]
    pub data: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemEvent {
    pub at: String,
    pub actor: String,
    pub from_status: Option<String>,
    pub to_status: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemRef {
    pub ref_type: String,
    pub r#ref: String,
    pub at: String,
}

impl Item {
    /// The text an item's projection embeds (§6): its STABLE fields — the
    /// title, then the description when there is one. Volatile fields
    /// (status, priority, data) are never embedded, so a status flip costs
    /// no re-embed; the title always is, so an item added with a title
    /// alone is still findable.
    pub fn projection_text(&self) -> String {
        let description = self.description.trim();
        if description.is_empty() {
            self.title.clone()
        } else {
            format!("{}\n\n{description}", self.title)
        }
    }
}

/// The dispatch contract (§6): everything an assignment is, fetched exact.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemDetail {
    #[serde(flatten)]
    pub item: Item,
    pub requires: Vec<i64>,
    pub refs: Vec<ItemRef>,
    pub events: Vec<ItemEvent>,
}

#[derive(Debug, Default, Clone)]
pub struct ItemUpdate {
    pub status: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub data: Option<String>,
    pub add_refs: Vec<(String, String)>,
    pub note: Option<String>,
    /// Optional CAS guard (§11): the update refuses unless the current
    /// status matches — for transitions that must not race.
    pub expect_status: Option<String>,
    pub actor: String,
    /// E3 outbox emission (item 26): written as a `bus_outbox` row in
    /// this update's ONE transaction, and ONLY when the update is a
    /// real status transition (`status` present and different) — the
    /// v1 closed emit list is transitions, so a same-status rewrite
    /// or a field-only update emits nothing however this is set.
    /// `None` (the default) is byte-identical legacy behavior.
    pub emit: Option<OutboxEmit>,
}

#[derive(Debug, Default, Clone)]
pub struct ItemFilter {
    pub item_type: Option<String>,
    pub status: Option<String>,
    /// Derived readiness: open items whose every dependency is done.
    pub ready: bool,
}

/// The frontier (§6): open, with every dependency done — appended to a
/// query over `items i`.
pub(crate) const FRONTIER_CLAUSE: &str = " AND i.status = 'open'
      AND NOT EXISTS (SELECT 1 FROM item_deps d JOIN items r ON r.id = d.requires_id
                      WHERE d.item_id = i.id AND r.status <> 'done')";

/// Emit stored JSON text as the value it encodes.
fn json_text<S: serde::Serializer>(text: &str, ser: S) -> std::result::Result<S::Ok, S::Error> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) => v.serialize(ser),
        Err(_) => ser.serialize_str(text),
    }
}

pub(crate) fn check_status(s: &str) -> Result<()> {
    if STATUSES.contains(&s) {
        Ok(())
    } else {
        Err(StoreError::UnknownVocab {
            what: "status",
            value: s.to_string(),
            expected: "open | in_progress | blocked | done | dropped",
        })
    }
}

fn check_ref_type(s: &str) -> Result<()> {
    if REF_TYPES.contains(&s) {
        Ok(())
    } else {
        Err(StoreError::UnknownVocab {
            what: "ref_type",
            value: s.to_string(),
            expected: "commit | record | file",
        })
    }
}

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        item_type: r.get(1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        status: r.get(4)?,
        priority: r.get(5)?,
        data: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

const ITEM_COLS: &str =
    "id, item_type, title, description, status, priority, data, created_at, updated_at";

fn get_item_tx(conn: &Connection, id: i64) -> Result<Option<Item>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ITEM_COLS} FROM items WHERE id = ?1"),
            params![id],
            row_to_item,
        )
        .optional()?)
}

/// Would adding edge `item -> requires` close a cycle? True iff `item` is
/// reachable FROM `requires` along existing dependency edges.
fn creates_cycle(conn: &Connection, item: i64, requires: i64) -> Result<bool> {
    if item == requires {
        return Ok(true);
    }
    let mut stack = vec![requires];
    let mut seen = std::collections::HashSet::new();
    let mut stmt = conn.prepare("SELECT requires_id FROM item_deps WHERE item_id = ?1")?;
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        let next: Vec<i64> = stmt
            .query_map(params![cur], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        for n in next {
            if n == item {
                return Ok(true);
            }
            stack.push(n);
        }
    }
    Ok(false)
}

/// Everything a new item is (grouped so the call sites stay readable and
/// clippy's argument budget stays intact).
#[derive(Debug, Default, Clone)]
pub struct NewItem {
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub priority: i64,
    pub requires: Vec<i64>,
    pub data: Option<String>,
    /// E3 outbox emission (item 26): written as a `bus_outbox` row in
    /// this add's ONE transaction, with the payload's `item_id`
    /// filled from the id the add assigns. `None` (the default) is
    /// byte-identical legacy behavior.
    pub emit: Option<OutboxEmit>,
}

/// The exact-plane ledger of one partition (§6): one of the two exact
/// surfaces (the other is `Collections`), borrowing the partition's
/// connection — the partition owns lifecycle and the semantic plane's
/// bookkeeping, not the operational state.
pub struct Ledger<'a> {
    p: &'a Partition,
}

/// Resolve an emit's `data` against what the ledger transaction
/// itself knows (E3 review): the assigned/current item id, its
/// cross-brain pointer under the SOURCE brain, the request-time
/// actor stamping this very write, and the item's effective title
/// (a status-only update carries the stored title, never an empty
/// caller default). Callers prepare the emit BEFORE the id exists
/// (delegation creation) and without the stored row (status-only
/// updates); the payload the publisher reads must still name the
/// item, its writer, and its title. Only a JSON-object `data` is
/// patched; anything else rides verbatim.
fn resolve_emit_data(
    source: Option<&brain_core::BrainName>,
    emit: &OutboxEmit,
    item_id: i64,
    actor: &str,
    title: &str,
) -> OutboxEmit {
    let mut emit = emit.clone();
    if let Some(obj) = emit.data.as_object_mut() {
        obj.insert("item_id".into(), serde_json::json!(item_id));
        if let Some(source) = source {
            obj.insert(
                "item_ref".into(),
                serde_json::json!(format!("{source}:items:{item_id}")),
            );
        }
        obj.insert("actor".into(), serde_json::json!(actor));
        let preview: String = title.chars().take(200).collect();
        obj.insert("title".into(), serde_json::json!(preview));
    }
    emit
}

impl Partition {
    pub fn ledger(&self) -> Ledger<'_> {
        Ledger { p: self }
    }
}

impl Ledger<'_> {
    pub fn count(&self) -> Result<usize> {
        let conn = self.p.conn();
        Ok(conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get::<_, i64>(0))? as usize)
    }

    /// `(row_ref, text)` for every item — the reconcile's want-list for
    /// the ledger (§6).
    pub fn projection_texts(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .list(&ItemFilter::default())?
            .into_iter()
            .map(|i| (format!("items:{}", i.id), i.projection_text()))
            .collect())
    }

    pub fn add(&self, new: &NewItem, actor: &str) -> Result<Item> {
        let NewItem {
            item_type,
            title,
            description,
            priority,
            requires,
            data,
            emit,
        } = new;
        // A malformed emit refuses before the mutation's transaction
        // opens: no item, no outbox row.
        if let Some(emit) = emit {
            validate_emit(emit)?;
        }
        if item_type.trim().is_empty() || title.trim().is_empty() {
            return Err(StoreError::UnknownVocab {
                what: "item",
                value: format!("{item_type:?}/{title:?}"),
                expected: "non-empty item_type and title",
            });
        }
        // Resolved BEFORE the conn lock: the fallback identity path
        // reads the manifest through the same connection.
        let source = emit.as_ref().and_then(|_| self.p.source_name().ok());
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for dep in requires {
            if get_item_tx(&tx, *dep)?.is_none() {
                return Err(StoreError::ItemNotFound(*dep));
            }
        }
        tx.execute(
            "INSERT INTO items (item_type, title, description, status, priority, data, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?6)",
            params![item_type, title, description, priority, data.as_deref().unwrap_or("{}"), now],
        )?;
        let id = tx.last_insert_rowid();
        for dep in requires {
            tx.execute(
                "INSERT OR IGNORE INTO item_deps (item_id, requires_id) VALUES (?1, ?2)",
                params![id, dep],
            )?;
        }
        tx.execute(
            "INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
             VALUES (?1, ?2, ?3, NULL, 'open', 'created')",
            params![id, now, actor],
        )?;
        // E3: the outbox row rides THIS transaction (no second tx),
        // its payload carrying the id just assigned.
        if let Some(emit) = emit {
            let emit = resolve_emit_data(source.as_ref(), emit, id, actor, title);
            insert_outbox_tx(&tx, &emit, Some(id), &now)?;
        }
        let item = get_item_tx(&tx, id)?.expect("just inserted");
        tx.commit()?;
        Ok(item)
    }

    /// Last-write-wins field updates with an optional `expect_status` CAS;
    /// a status change appends an event. Returns the updated item plus
    /// whether its projected text (title, description) changed — the
    /// caller re-projects it.
    pub fn update(&self, id: i64, u: &ItemUpdate) -> Result<(Item, bool)> {
        if let Some(s) = &u.status {
            check_status(s)?;
        }
        if let Some(s) = &u.expect_status {
            check_status(s)?;
        }
        for (t, _) in &u.add_refs {
            check_ref_type(t)?;
        }
        if let Some(emit) = &u.emit {
            validate_emit(emit)?;
        }
        // Creation's non-empty invariant holds across updates too.
        if u.title.as_ref().is_some_and(|t| t.trim().is_empty()) {
            return Err(StoreError::UnknownVocab {
                what: "title",
                value: u.title.clone().unwrap_or_default(),
                expected: "a non-empty title",
            });
        }
        let source = u.emit.as_ref().and_then(|_| self.p.source_name().ok());
        let now = Utc::now().to_rfc3339();
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        if let Some(expected) = &u.expect_status {
            if &current.status != expected {
                return Err(StoreError::StatusConflict {
                    id,
                    expected: expected.clone(),
                    actual: current.status.clone(),
                });
            }
        }

        tx.execute(
            "UPDATE items SET
               title = COALESCE(?2, title),
               description = COALESCE(?3, description),
               status = COALESCE(?4, status),
               priority = COALESCE(?5, priority),
               data = COALESCE(?6, data),
               updated_at = ?7
             WHERE id = ?1",
            params![
                id,
                u.title,
                u.description,
                u.status,
                u.priority,
                u.data,
                now
            ],
        )?;
        if let Some(next) = &u.status {
            if next != &current.status {
                tx.execute(
                    "INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, now, u.actor, current.status, next, u.note],
                )?;
                // E3: the emit rides the REAL transition, in this
                // same transaction — a CAS failure above returned
                // before any of this, and the dropped tx rolled the
                // whole update (emit included) back.
                if let Some(emit) = &u.emit {
                    let effective_title = u.title.as_deref().unwrap_or(&current.title);
                    let emit =
                        resolve_emit_data(source.as_ref(), emit, id, &u.actor, effective_title);
                    insert_outbox_tx(&tx, &emit, Some(id), &now)?;
                }
            }
        }
        for (t, r) in &u.add_refs {
            tx.execute(
                "INSERT OR IGNORE INTO item_refs (item_id, ref_type, ref, at) VALUES (?1, ?2, ?3, ?4)",
                params![id, t, r, now],
            )?;
        }
        let item = get_item_tx(&tx, id)?.expect("updated");
        tx.commit()?;
        let reproject = item.projection_text() != current.projection_text();
        Ok((item, reproject))
    }

    /// The dispatch contract: row + deps + refs + recent events, exact.
    pub fn get(&self, id: i64) -> Result<ItemDetail> {
        let conn = self.p.conn();
        let item = get_item_tx(&conn, id)?.ok_or(StoreError::ItemNotFound(id))?;
        let mut stmt = conn
            .prepare("SELECT requires_id FROM item_deps WHERE item_id = ?1 ORDER BY requires_id")?;
        let requires: Vec<i64> = stmt
            .query_map(params![id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect();
        let mut stmt =
            conn.prepare("SELECT ref_type, ref, at FROM item_refs WHERE item_id = ?1 ORDER BY at")?;
        let refs: Vec<ItemRef> = stmt
            .query_map(params![id], |r| {
                Ok(ItemRef {
                    ref_type: r.get(0)?,
                    r#ref: r.get(1)?,
                    at: r.get(2)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        let mut stmt = conn.prepare(
            "SELECT at, actor, from_status, to_status, note FROM item_events
             WHERE item_id = ?1 ORDER BY id DESC LIMIT 20",
        )?;
        let events: Vec<ItemEvent> = stmt
            .query_map(params![id], |r| {
                Ok(ItemEvent {
                    at: r.get(0)?,
                    actor: r.get(1)?,
                    from_status: r.get(2)?,
                    to_status: r.get(3)?,
                    note: r.get(4)?,
                })
            })?
            .filter_map(|r| r.ok())
            .collect();
        Ok(ItemDetail {
            item,
            requires,
            refs,
            events,
        })
    }

    pub fn list(&self, f: &ItemFilter) -> Result<Vec<Item>> {
        if let Some(s) = &f.status {
            check_status(s)?;
        }
        let conn = self.p.conn();
        let mut sql = format!("SELECT {ITEM_COLS} FROM items i WHERE 1=1");
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(t) = &f.item_type {
            sql.push_str(" AND i.item_type = ?");
            args.push(Box::new(t.clone()));
        }
        if let Some(s) = &f.status {
            sql.push_str(" AND i.status = ?");
            args.push(Box::new(s.clone()));
        }
        if f.ready {
            sql.push_str(FRONTIER_CLAUSE);
        }
        sql.push_str(" ORDER BY i.priority DESC, i.id");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            row_to_item,
        )?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// Add dependency edges; refuses cycles (the DAG is a correctness
    /// constraint, not a suggestion).
    pub fn link(&self, id: i64, requires: &[i64]) -> Result<()> {
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        get_item_tx(&tx, id)?.ok_or(StoreError::ItemNotFound(id))?;
        for dep in requires {
            get_item_tx(&tx, *dep)?.ok_or(StoreError::ItemNotFound(*dep))?;
            if creates_cycle(&tx, id, *dep)? {
                return Err(StoreError::DependencyCycle {
                    item: id,
                    requires: *dep,
                });
            }
            tx.execute(
                "INSERT OR IGNORE INTO item_deps (item_id, requires_id) VALUES (?1, ?2)",
                params![id, dep],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::Manifest;
    use brain_core::{BrainName, HostOrigin};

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

    #[test]
    fn update_refuses_blank_titles_and_data_serializes_as_json() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "bug".into(),
                    title: "flaky test".into(),
                    data: Some(r#"{"severity":"high","count":2}"#.into()),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        let v = serde_json::to_value(&a).unwrap();
        assert_eq!(v["data"]["severity"], "high", "data is a JSON value: {v}");
        assert_eq!(v["data"]["count"], 2);
        let detail = serde_json::to_value(p.ledger().get(a.id).unwrap()).unwrap();
        assert_eq!(detail["data"]["count"], 2, "flattened detail agrees");

        for blank in ["", "   ", "\t"] {
            let err = p
                .ledger()
                .update(
                    a.id,
                    &ItemUpdate {
                        title: Some(blank.into()),
                        actor: "test".into(),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert!(
                matches!(err, StoreError::UnknownVocab { what: "title", .. }),
                "{err}"
            );
        }
        assert_eq!(p.ledger().get(a.id).unwrap().item.title, "flaky test");
    }

    #[test]
    fn add_get_update_with_events_and_refs() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "build the thing".into(),
                    description: "make it real".into(),
                    priority: 5,
                    requires: vec![],
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        assert_eq!((a.status.as_str(), a.priority), ("open", 5));

        let (updated, reproject) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    add_refs: vec![("commit".into(), "abc123".into())],
                    note: Some("dispatched".into()),
                    actor: "orchestrator".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(updated.status, "in_progress");
        assert!(!reproject, "status flips never re-project");

        let detail = p.ledger().get(a.id).unwrap();
        assert_eq!(detail.refs.len(), 1);
        assert_eq!(detail.refs[0].r#ref, "abc123");
        // created + transition events, newest first.
        assert_eq!(detail.events.len(), 2);
        assert_eq!(detail.events[0].to_status.as_deref(), Some("in_progress"));
        assert_eq!(detail.events[0].note.as_deref(), Some("dispatched"));

        // Description change flags re-projection.
        let (_, reproject) = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    description: Some("make it real, but better".into()),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(reproject);
    }

    #[test]
    fn cas_guard_refuses_racing_transitions() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "t".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![],
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        p.ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    actor: "one".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("in_progress".into()),
                    expect_status: Some("open".into()),
                    actor: "two".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::StatusConflict { .. }), "{err}");
    }

    #[test]
    fn frontier_is_derived_from_deps() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "a".into(),
                    description: "".into(),
                    priority: 2,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let b = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "b".into(),
                    description: "".into(),
                    priority: 1,
                    requires: vec![a.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let c = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "phase".into(),
                    title: "c".into(),
                    description: "".into(),
                    priority: 3,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();

        let ready = p
            .ledger()
            .list(&ItemFilter {
                ready: true,
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<i64> = ready.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![c.id, a.id], "priority order; b blocked by a");

        p.ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let ready = p
            .ledger()
            .list(&ItemFilter {
                ready: true,
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<i64> = ready.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![c.id, b.id], "b unblocked once a is done");
    }

    #[test]
    fn cycles_and_unknown_vocab_are_refused() {
        let (_d, p) = partition();
        let a = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "a".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let b = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "b".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![a.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        let c = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "t".into(),
                    title: "c".into(),
                    description: "".into(),
                    priority: 0,
                    requires: vec![b.id],
                    ..Default::default()
                },
                "t",
            )
            .unwrap();
        // a -> b -> c exists as deps of; adding a requires c closes the loop.
        let err = p.ledger().link(a.id, &[c.id]).unwrap_err();
        assert!(matches!(err, StoreError::DependencyCycle { .. }), "{err}");
        let err = p.ledger().link(a.id, &[a.id]).unwrap_err();
        assert!(matches!(err, StoreError::DependencyCycle { .. }), "{err}");

        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    status: Some("ready".into()),
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
        let err = p
            .ledger()
            .update(
                a.id,
                &ItemUpdate {
                    add_refs: vec![("branch".into(), "x".into())],
                    actor: "t".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::UnknownVocab { .. }), "{err}");
        let err = p.ledger().get(999).unwrap_err();
        assert!(matches!(err, StoreError::ItemNotFound(999)), "{err}");
    }
}
