//! The row bridge (DESIGN-v1 §6, §9): SQL rows reach the vector space
//! through a projection of their stable fields; the LIVE row answers at
//! assembly and on follow. Nothing exact is ever read from the index.

use async_trait::async_trait;
use brain_core::Pointer;
use brain_store::{SearchSpec, StateHit};
use serde_json::{json, Value};

use crate::bridge::{Bridge, FollowOpts, Found};
use crate::envelope::{Envelope, Follow, Payload};
use crate::error::{invalid, not_found, Result};
use crate::hash::content_hash;
use crate::think::AttachedBrain;

/// Projection pool size per partition: small — plans hold few items and
/// knowledge should dominate a mixed page.
const STATE_K: usize = 8;

pub struct RowBridge;

pub const VIEWS: &[&str] = &["row"];

/// The projected collection the ledger lives in. Collections declared by
/// the architect join here in P5.2 (generic `row_ref`).
const ITEMS: &str = "items";

fn item_id(pointer: &Pointer) -> Result<i64> {
    match pointer {
        Pointer::Row {
            collection, key, ..
        } if collection == ITEMS => key
            .parse::<i64>()
            .map_err(|_| invalid(format!("row key {key:?} is not an item id"))),
        Pointer::Row { collection, .. } => Err(invalid(format!(
            "collection {collection:?} is not projected yet (collections land in P5.2)"
        ))),
        other => Err(invalid(format!(
            "the row bridge follows row pointers, not {}",
            other.source()
        ))),
    }
}

#[async_trait]
impl Bridge for RowBridge {
    fn sources(&self) -> &'static [&'static str] {
        &["row"]
    }

    fn views(&self) -> &'static [&'static str] {
        VIEWS
    }

    async fn find(
        &self,
        brain: &AttachedBrain<'_>,
        query_dense: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        // Rows carry none of the record vocabulary (kind, topics, tags,
        // confidence): a query that filters on any of it is asking for
        // records only, and a row would violate the filter it passed.
        let record_filters_active = spec.kind.is_some()
            || !spec.topics.is_empty()
            || !spec.tags.is_empty()
            || spec.min_confidence.is_some();
        if record_filters_active {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        for hit in brain.knowledge.search_state(query_dense, STATE_K).await? {
            let Ok(pointer) = Pointer::from_row_ref(brain.brain.clone(), &hit.item_ref) else {
                tracing::warn!(row_ref = %hit.item_ref, "skipping projection with an unparseable row_ref");
                continue;
            };
            out.push(Found {
                pointer,
                distance: hit.distance,
                matrix: hit
                    .colbert
                    .clone()
                    .map(|b| (b, hit.colbert_tokens.max(0) as usize)),
                at: hit.embedded_at.clone(),
                group: hit.item_ref.clone(),
                detail: Box::new(hit),
            });
        }
        Ok(out)
    }

    fn priors(&self, _brain: &AttachedBrain<'_>, _found: &Found) -> Result<(f32, f32)> {
        // Rows carry no confidence/feedback machinery; they compete on
        // semantic match + freshness alone.
        Ok((1.0, 0.0))
    }

    async fn assemble(
        &self,
        stores: &[AttachedBrain<'_>],
        brain_idx: usize,
        found: &Found,
        score: f32,
    ) -> Result<Option<Envelope>> {
        let store = &stores[brain_idx];
        let hit = found
            .detail
            .downcast_ref::<StateHit>()
            .expect("row bridge detail is a StateHit");
        let Pointer::Row {
            collection, key, ..
        } = &found.pointer
        else {
            return Ok(None);
        };
        // The projection FOUND it; the LIVE row answers (§6). A deleted
        // row just drops out of the page.
        let Ok(id) = item_id(&found.pointer) else {
            return Ok(None);
        };
        let Ok(detail) = store.partition.item_get(id) else {
            return Ok(None);
        };
        let row = &detail.item;
        let projection_stale = hit.description_hash != content_hash(&row.description);
        Ok(Some(Envelope {
            pointer: found.pointer.clone(),
            brain: store.brain.clone(),
            answered_by: "semantic",
            score,
            cost: 0,
            excerpt: row.description.clone(),
            follow: Follow {
                pointer: found.pointer.clone(),
                views: VIEWS.to_vec(),
            },
            leads: vec![],
            payload: Payload::Row {
                collection: collection.clone(),
                key: key.clone(),
                title: row.title.clone(),
                row: serde_json::to_value(row).unwrap_or(Value::Null),
                projection_stale,
            },
        }))
    }

    async fn follow(
        &self,
        brain: &AttachedBrain<'_>,
        pointer: &Pointer,
        view: Option<&str>,
        _opts: &FollowOpts,
    ) -> Result<Value> {
        let id = item_id(pointer)?;
        match view.unwrap_or(VIEWS[0]) {
            // The exact read: row + deps + refs + recent events, live.
            "row" => {
                let detail = brain.partition.item_get(id).map_err(|e| match e {
                    brain_store::StoreError::ItemNotFound(_) => {
                        not_found(format!("no row {pointer}"))
                    }
                    other => other.into(),
                })?;
                let mut v = serde_json::to_value(&detail).unwrap_or(Value::Null);
                v["ref"] = json!(pointer.to_string());
                Ok(v)
            }
            other => Err(invalid(format!(
                "unknown view {other:?} for a row pointer: expected row"
            ))),
        }
    }
}
