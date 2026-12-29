//! The view bridge (DESIGN-v1 §8.3, §9): how a QUESTION reaches the
//! vector space. A `view` record's prose body is projected (it embeds like
//! any record — the descriptor is a record, so reconcile is ordinary); its
//! typed `query` is the payload, run read-only at assembly against the
//! partition the driver names, and the bounded result is inlined with the
//! query echoed so the agent can rerun it wider. Nothing is ever stale
//! because nothing was stored.

use async_trait::async_trait;
use brain_core::chunk::{ContentClass, TokenCounter};
use brain_core::{BrainName, Pointer, ViewQuery};
use brain_store::{ChunkHit, QueryResult, SearchSpec};
use serde_json::{json, Value};

use crate::bridge::{Bridge, FollowOpts, Found, Space, ViewRunner, CHUNK_BRIDGE};
use crate::bridges::chunk::{current_record, entity_of, leads_for, resolve};
use crate::envelope::{Envelope, Follow, Payload, ViewEchoMode};
use crate::error::{invalid, Result};
use crate::think::AttachedBrain;

/// The record kind this bridge serves.
pub const VIEW_KIND: &str = "view";

/// Stage-1 pool size per partition: descriptors are few.
const VIEW_K: usize = 16;
/// The inline preview at assembly: a glance, not the answer.
pub const PREVIEW_ROWS: usize = 10;
pub const PREVIEW_BYTES: usize = 8 * 1024;
/// A follow of the result reads more, still bounded — `braind:query`
/// is the full surface.
const FOLLOW_ROWS: usize = 100;
const DEFAULT_FOLLOW_BUDGET: usize = 2048;
/// Per-query wall clock for previews: several views may assemble on one
/// page, so each gets a fraction of `braind:query`'s budget.
pub const PREVIEW_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
/// Text cells longer than this are cut in a preview.
const PREVIEW_CELL_CHARS: usize = 240;

pub struct ViewBridge;

pub const VIEWS: &[&str] = &["result", "record", "evidence", "chain"];

/// A stored query (brain canonical), parsed.
fn stored_query(raw: Option<&str>, owner: &BrainName) -> std::result::Result<ViewQuery, String> {
    let raw = raw.ok_or_else(|| "this view record carries no query".to_string())?;
    let mut q: ViewQuery =
        serde_json::from_str(raw).map_err(|e| format!("stored view query is malformed: {e}"))?;
    if q.brain.is_none() {
        q.brain = Some(owner.to_string());
    }
    Ok(q)
}

/// The partition a stored query targets (canonical) and the query as the
/// agent sees it (brain spelled locally).
fn presented(
    q: &ViewQuery,
    views: &dyn ViewRunner,
) -> std::result::Result<(BrainName, ViewQuery), String> {
    let canonical = BrainName::parse(q.brain.as_deref().unwrap_or_default())
        .map_err(|e| format!("stored view query names an invalid brain: {e}"))?;
    let shown = ViewQuery {
        brain: Some(views.localize(&canonical).to_string()),
        ..q.clone()
    };
    Ok((canonical, shown))
}

/// Cut long text cells so one wide row cannot dominate a page; reports
/// whether anything was cut.
fn clip(result: &mut QueryResult) -> bool {
    let mut clipped = false;
    for row in &mut result.rows {
        for cell in row.iter_mut() {
            if let Value::String(s) = cell {
                if s.chars().count() > PREVIEW_CELL_CHARS {
                    let cut: String = s.chars().take(PREVIEW_CELL_CHARS).collect();
                    *s = format!("{cut}…");
                    clipped = true;
                }
            }
        }
    }
    clipped
}

#[async_trait]
impl Bridge for ViewBridge {
    fn views(&self) -> &'static [&'static str] {
        VIEWS
    }

    async fn find(
        &self,
        brain: &AttachedBrain<'_>,
        query_dense: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        // A `where` selects rows; a kind filter for anything else selects
        // other records.
        if spec.rows.is_some() || spec.kind.as_deref().is_some_and(|k| k != VIEW_KIND) {
            return Ok(vec![]);
        }
        let spec = SearchSpec {
            k: VIEW_K,
            window_floor: brain.window_floor.clone(),
            kind: Some(VIEW_KIND.to_string()),
            ..spec.clone()
        };
        let mut out = Vec::new();
        for mut hit in brain.knowledge.search_chunks(query_dense, &spec).await? {
            // The same residual shadow filter as the corpus bridge.
            match brain.partition.resolve(&hit.entity_id)? {
                Some(s) if !s.tombstoned && s.current_version_id == hit.version_id => {}
                _ => continue,
            }
            out.push(Found {
                // A descriptor is addressed as its record: its payload is
                // the query's result, not a position in a document.
                pointer: Pointer::record(brain.brain.clone(), &hit.entity_id),
                distance: hit.distance,
                matrix: hit
                    .colbert
                    .take()
                    .map(|b| (b, hit.colbert_tokens.max(0) as usize)),
                at: hit.created_at.clone(),
                sparse: None,
                group: hit.entity_id.clone(),
                detail: Box::new(hit),
            });
        }
        Ok(out)
    }

    fn priors(&self, brain: &AttachedBrain<'_>, found: &Found) -> Result<(f32, f32)> {
        let hit = found
            .detail
            .downcast_ref::<ChunkHit>()
            .expect("view bridge detail is a ChunkHit");
        Ok((hit.confidence, brain.partition.utility(&hit.entity_id)?))
    }

    async fn assemble(
        &self,
        space: &Space<'_>,
        brain_idx: usize,
        found: &Found,
        score: f32,
    ) -> Result<Option<Envelope>> {
        let store = &space.stores[brain_idx];
        let hit = found
            .detail
            .downcast_ref::<ChunkHit>()
            .expect("view bridge detail is a ChunkHit");
        let Some(record) = store
            .knowledge
            .fetch_records(std::slice::from_ref(&hit.version_id))
            .await?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        if !store
            .partition
            .resolve(&hit.entity_id)?
            .is_some_and(|s| !s.tombstoned && s.current_version_id == hit.version_id)
        {
            return Ok(None);
        }
        // Backfill: run the query now. A query that cannot run is reported
        // on the envelope, never a failed search — the descriptor still
        // says where the data lives.
        let mut error = None;
        let mut result = None;
        let mut clipped = false;
        let shown = match stored_query(record.query.as_deref(), &store.canonical)
            .and_then(|q| presented(&q, space.views))
        {
            Ok((canonical, shown)) => {
                match space
                    .views
                    .preview(
                        &canonical,
                        &shown.sql,
                        &shown.params,
                        PREVIEW_ROWS,
                        PREVIEW_BYTES,
                    )
                    .await
                {
                    Ok(mut r) => {
                        clipped = clip(&mut r);
                        result = Some(r);
                    }
                    Err(e) => error = Some(e.to_string()),
                }
                shown
            }
            Err(e) => {
                error = Some(e);
                ViewQuery {
                    brain: None,
                    sql: String::new(),
                    params: vec![],
                }
            }
        };
        let record_ptr = Pointer::record(store.brain.clone(), &record.entity_id);
        Ok(Some(Envelope {
            pointer: record_ptr.clone(),
            brain: store.brain.clone(),
            answered_by: "semantic",
            score,
            cost: 0,
            excerpt: hit.text.clone(),
            follow: Follow {
                pointer: record_ptr.clone(),
                views: VIEWS.to_vec(),
            },
            leads: leads_for(space.stores, brain_idx, &record, None)?,
            payload: Payload::View {
                record: record_ptr,
                title: record.title.clone(),
                topics: record.topics.clone(),
                query_ref: brain_core::query_ref(&shown),
                query: match ViewEchoMode::from_env() {
                    ViewEchoMode::Full => Some(shown),
                    ViewEchoMode::Hashed => None,
                },
                result,
                clipped,
                error,
            },
        }))
    }

    async fn follow(
        &self,
        brain: &AttachedBrain<'_>,
        views: &dyn ViewRunner,
        pointer: &Pointer,
        view: Option<&str>,
        opts: &FollowOpts,
    ) -> Result<Value> {
        match view.unwrap_or(VIEWS[0]) {
            "result" => {
                let entity = entity_of(pointer)?;
                let shadow = resolve(brain, entity)?;
                let rec = current_record(brain, &shadow).await?;
                let (canonical, shown) = stored_query(rec.query.as_deref(), &brain.canonical)
                    .and_then(|q| presented(&q, views))
                    .map_err(invalid)?;
                // M3: a supplied query_ref must match the stored query;
                // a tampered/unknown ref refuses, never substitutes.
                let expected_ref = brain_core::query_ref(&shown);
                if let Some(supplied) = &opts.query_ref {
                    if supplied != &expected_ref {
                        return Err(invalid(format!(
                            "query_ref {supplied:?} does not match this view's stored query ({expected_ref}); refusing to run a substituted query"
                        )));
                    }
                }
                let budget = opts.budget_tokens.unwrap_or(DEFAULT_FOLLOW_BUDGET).max(1);
                // Byte cap follows the token budget at corrected JSON
                // pricing (~1.891/4 tokens per byte), not legacy 4 B/token.
                let byte_cap = if brain_core::chunk::AccountingMode::from_env()
                    == brain_core::chunk::AccountingMode::LegacyEst
                {
                    budget.saturating_mul(4)
                } else {
                    budget.saturating_mul(2)
                };
                let mut result = views
                    .preview(&canonical, &shown.sql, &shown.params, FOLLOW_ROWS, byte_cap)
                    .await?;
                let clipped = clip(&mut result);
                let mut cost = TokenCounter::count_accounted_as(
                    &serde_json::to_string(&result).unwrap_or_default(),
                    ContentClass::Json,
                );
                // Enforce the follow budget: drop trailing rows until
                // the corrected cost fits, keeping at least one row.
                while cost > budget && result.rows.len() > 1 {
                    result.rows.pop();
                    result.truncated = true;
                    cost = TokenCounter::count_accounted_as(
                        &serde_json::to_string(&result).unwrap_or_default(),
                        ContentClass::Json,
                    );
                }
                Ok(json!({
                    "ref": Pointer::record(brain.brain.clone(), entity).to_string(),
                    "title": rec.title,
                    "query": shown,
                    "query_ref": expected_ref,
                    "result": result,
                    "clipped": clipped,
                    "cost": cost,
                    "rerun": "braind:query with this query's brain, sql and params (and a higher limit) returns every row whole",
                }))
            }
            // The descriptor itself: the corpus bridge reads the record;
            // the query is presented with its brain spelled locally.
            other @ ("record" | "evidence" | "chain") => {
                let mut out = CHUNK_BRIDGE
                    .follow(brain, views, pointer, Some(other), opts)
                    .await?;
                if let Some(raw) = out
                    .get("query")
                    .filter(|q| !q.is_null() && out["kind"] == VIEW_KIND)
                {
                    if let Ok((_, shown)) = stored_query(Some(&raw.to_string()), &brain.canonical)
                        .and_then(|q| presented(&q, views))
                    {
                        out["query"] = json!(shown);
                    }
                }
                Ok(out)
            }
            other => Err(invalid(format!(
                "unknown view {other:?} for a view record: expected {}",
                VIEWS.join(" | ")
            ))),
        }
    }
}
