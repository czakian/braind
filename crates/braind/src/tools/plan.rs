//! plan — the ledger, one verb (DESIGN-v1 §6, §8.2).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "plan",
            "The plan ledger, one verb: exact operational state (items, deps, events, refs). An assignment is brain + id, fetched exact via get — the dispatch contract.",
            PlanArgs,
            plan
        ),
    ]
}

// ── plan: the ledger, one verb (DESIGN-v1 §6, §8) ───────────────────────

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanArgs {
    /// The plan's brain.
    brain: String,
    /// add | update | get | list | link
    op: String,
    #[serde(default)]
    /// Short slug (phase, bug, task, ...).
    item_type: Option<String>,
    #[serde(default)]
    /// Item title.
    title: Option<String>,
    #[serde(default)]
    /// The embedded, searchable part.
    description: Option<String>,
    #[serde(default)]
    /// Priority (higher first).
    priority: Option<i64>,
    #[serde(default)]
    /// Dependency item ids.
    requires: Vec<i64>,
    #[serde(default)]
    /// JSON escape hatch.
    data: Option<Value>,
    #[serde(default)]
    /// Item id.
    id: Option<i64>,
    #[serde(default)]
    /// open | in_progress | blocked | done | dropped
    status: Option<String>,
    #[serde(default)]
    /// [type, ref] pairs wiring commits/records/files to the task.
    add_refs: Vec<(String, String)>,
    #[serde(default)]
    /// Event note on a status change.
    note: Option<String>,
    #[serde(default)]
    /// CAS guard: refuse unless the current status matches.
    expect_status: Option<String>,
    #[serde(default)]
    /// List only the derived frontier (open, deps done).
    ready: Option<bool>,
}

fn require<T>(v: Option<T>, what: &str, op: &str) -> Result<T> {
    v.ok_or_else(|| refuse(format!("plan {op} requires {what}")))
}

/// Project one item, DEFERRING failure (§6): the SQL write is already
/// committed and authoritative; a projection that could not be built is
/// warned, flagged, and rebuilt by the hash-driven reconcile on the next
/// ledger write (or at open). Failing the call here would tell the caller
/// a committed write failed and invite a duplicate add.
async fn project_deferred(
    state: &AppState,
    brain: &OpenBrain,
    id: i64,
    description: &str,
) -> &'static str {
    match state
        .projector
        .project_item(&brain.knowledge, id, description)
        .await
    {
        Ok(()) => "current",
        Err(e) => {
            tracing::warn!(error = %e, item = id, "item projection failed; deferred to reconcile");
            brain.projection_dirty.mark();
            "deferred"
        }
    }
}

/// Under the write lock: if any projection is known stale, reconcile the
/// whole index against the rows before this write's own projection.
async fn reconcile_if_dirty(state: &AppState, brain: &OpenBrain) {
    if !brain.projection_dirty.is_set() {
        return;
    }
    match state
        .projector
        .reconcile(&brain.partition, &brain.knowledge)
        .await
    {
        Ok(r) if r.failed == 0 => {
            tracing::info!(changed = r.changed, "reconciled row projections");
            brain.projection_dirty.clear();
        }
        Ok(r) => tracing::warn!(
            changed = r.changed,
            failed = r.failed,
            "reconcile left rows deferred; still dirty"
        ),
        Err(e) => tracing::warn!(error = %e, "projection reconcile failed; still deferred"),
    }
}

fn with_projection(item: &brain_store::Item, projection: &str) -> Result<Value> {
    let mut v = serde_json::to_value(item).map_err(|e| refuse(e.to_string()))?;
    v["projection"] = json!(projection);
    Ok(v)
}

pub async fn plan(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: PlanArgs = parse_args(args)?;
    let name = parse_name(state, &a.brain)?;
    let brain = state.brain(&name).await?;
    let actor = origin_json(state, session_id);
    match a.op.as_str() {
        "add" => {
            let item_type = require(a.item_type, "item_type", "add")?;
            let title = require(a.title, "title", "add")?;
            let description = a.description.unwrap_or_default();
            // Ledger mutation + projection are ONE unit under the brain's
            // write lock: interleaved writes could otherwise commit SQL in
            // one order and embeddings in another, leaving the index
            // holding an older description.
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let item = brain.partition.ledger().add(
                &brain_store::ledger::NewItem {
                    item_type,
                    title,
                    description: description.clone(),
                    priority: a.priority.unwrap_or(0),
                    requires: a.requires,
                    data: a.data.map(|d| d.to_string()),
                },
                &actor,
            )?;
            let projection = project_deferred(state, &brain, item.id, &description).await;
            with_projection(&item, projection)
        }
        "update" => {
            let id = require(a.id, "id", "update")?;
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let (item, reproject) = brain.partition.ledger().update(
                id,
                &ItemUpdate {
                    status: a.status,
                    title: a.title,
                    description: a.description,
                    priority: a.priority,
                    data: a.data.map(|d| d.to_string()),
                    add_refs: a.add_refs,
                    note: a.note,
                    expect_status: a.expect_status,
                    actor,
                },
            )?;
            let projection = if reproject {
                project_deferred(state, &brain, item.id, &item.description).await
            } else {
                "unchanged"
            };
            with_projection(&item, projection)
        }
        "get" => {
            let id = require(a.id, "id", "get")?;
            let detail = brain.partition.ledger().get(id)?;
            Ok(serde_json::to_value(&detail).map_err(|e| refuse(e.to_string()))?)
        }
        "list" => {
            let items = brain.partition.ledger().list(&ItemFilter {
                item_type: a.item_type,
                status: a.status,
                ready: a.ready.unwrap_or(false),
            })?;
            Ok(json!({ "items": items }))
        }
        "link" => {
            let id = require(a.id, "id", "link")?;
            if a.requires.is_empty() {
                return Err(refuse("plan link requires a non-empty requires list"));
            }
            brain.partition.ledger().link(id, &a.requires)?;
            Ok(serde_json::to_value(&brain.partition.ledger().get(id)?)
                .map_err(|e| refuse(e.to_string()))?)
        }
        other => Err(refuse(format!(
            "unknown plan op {other:?}: expected add | update | get | list | link"
        ))),
    }
}
