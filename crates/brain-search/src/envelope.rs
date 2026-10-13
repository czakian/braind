//! The think response shape (DESIGN-v1 §8.2): every result is a TYPED
//! POINTER into a backing source, with a common header and a payload that
//! is specific to the source. The agent never guesses whether a hit is a
//! paragraph or a row — `source` says, and `follow` names the next step.

use std::collections::BTreeMap;

use brain_core::chunk::est_tokens;
use brain_core::{BrainName, Pointer, ViewQuery};
use brain_store::QueryResult;
use serde::Serialize;

/// Structural overhead charged per envelope on top of its excerpt and
/// leads — keys, pointer, score, hints.
pub const ENVELOPE_OVERHEAD_TOKENS: usize = 60;

/// Backlinks are derived by scanning every record, so a heavily-referenced
/// record could otherwise emit unboundedly many leads and blow the envelope
/// budget. Capped like topic neighbors — the full set is one hop away.
pub const MAX_BACKLINKS: usize = 5;
pub const MAX_TOPIC_NEIGHBORS: usize = 3;

#[derive(Debug, Clone, Serialize)]
pub struct Lead {
    pub kind: &'static str,
    /// A pointer when resolved; a brain name for unresolved cross-brain
    /// edges (the knowledge routes you).
    pub target: String,
    pub note: String,
}

/// Charge each lead its target + note token estimate plus a small
/// structural overhead. One definition shared by the assembler and its
/// tests.
pub fn lead_cost(lead: &Lead) -> usize {
    est_tokens(&lead.target) + est_tokens(&lead.note) + 2
}

/// The source-native next step for a hit: the pointer to pass and the
/// views it accepts. Bridges (§9) fill the view lists per source.
#[derive(Debug, Clone, Serialize)]
pub struct Follow {
    #[serde(rename = "ref")]
    pub pointer: Pointer,
    pub views: Vec<&'static str>,
}

/// What a hit IS, by backing source. Serialized flattened into the
/// envelope with a `source` tag.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Payload {
    /// A snippet of a record's current version (the corpus bridge).
    Chunk {
        /// The record this chunk belongs to.
        record: Pointer,
        title: String,
        kind: String,
        topics: Vec<String>,
        confidence: f32,
        /// v1 has no decay staleness (windows retire knowledge); kept for
        /// the envelope contract.
        stale: bool,
        raw: bool,
        needs_evidence: bool,
        breadcrumb: String,
        chunk_index: usize,
    },
    /// A SQL row found through its projection (or selected exactly by
    /// `where`) and answered LIVE at assembly (the row bridge).
    Row {
        collection: String,
        key: String,
        title: String,
        row: serde_json::Value,
        /// The projection lags the row iff the projected text changed and
        /// the re-embed hasn't landed yet. Absent when no projection was
        /// involved (an exact `where` selection).
        #[serde(skip_serializing_if = "Option::is_none")]
        projection_stale: Option<bool>,
    },
    /// A view descriptor found by its prose, answered by its query run
    /// LIVE at assembly (the view bridge, §8.3): the bounded result is
    /// inlined and the query echoed so the agent can rerun it wider
    /// through `braind:query`.
    View {
        record: Pointer,
        title: String,
        topics: Vec<String>,
        /// The query as `braind:query` takes it, brain spelled locally.
        query: ViewQuery,
        /// The preview; `None` when the query could not run (`error`).
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<QueryResult>,
        /// Long text cells were cut for the preview (the rerun returns
        /// them whole).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
        /// Why the query did not run (its partition is gone, its schema
        /// moved on) — loud, but never a failed search.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Envelope {
    /// The typed pointer this hit IS (a chunk pointer for chunks, a row
    /// pointer for rows).
    #[serde(rename = "ref")]
    pub pointer: Pointer,
    pub brain: BrainName,
    /// Which index answered: `semantic` (vector space) or `exact` (SQL).
    pub answered_by: &'static str,
    pub score: f32,
    /// Tokens this envelope charged against the budget.
    pub cost: usize,
    pub excerpt: String,
    pub follow: Follow,
    pub leads: Vec<Lead>,
    #[serde(flatten)]
    pub payload: Payload,
}

impl Envelope {
    pub fn title(&self) -> &str {
        match &self.payload {
            Payload::Chunk { title, .. }
            | Payload::Row { title, .. }
            | Payload::View { title, .. } => title,
        }
    }

    /// The record a chunk or view hit belongs to; rows have none.
    pub fn record(&self) -> Option<&Pointer> {
        match &self.payload {
            Payload::Chunk { record, .. } | Payload::View { record, .. } => Some(record),
            Payload::Row { .. } => None,
        }
    }

    /// The `source` tag the payload serializes under.
    pub fn source(&self) -> &'static str {
        match self.payload {
            Payload::Chunk { .. } => "chunk",
            Payload::Row { .. } => "row",
            Payload::View { .. } => "view",
        }
    }

    pub fn is_row(&self) -> bool {
        matches!(self.payload, Payload::Row { .. })
    }

    /// The budget charge: excerpt + structure + leads + any variable-size
    /// payload (a row's inline fields are text the reader receives, so the
    /// budget must count them).
    pub fn compute_cost(&self) -> usize {
        let payload = match &self.payload {
            Payload::Row { row, .. } => est_tokens(&row.to_string()),
            Payload::Chunk { .. } => 0,
            Payload::View {
                query,
                result,
                error,
                ..
            } => {
                // The whole echoed query: its params ride every envelope.
                est_tokens(&serde_json::to_string(query).unwrap_or_default())
                    + result.as_ref().map_or(0, |r| {
                        est_tokens(&serde_json::to_string(r).unwrap_or_default())
                    })
                    + error.as_deref().map_or(0, est_tokens)
            }
        };
        est_tokens(&self.excerpt)
            + ENVELOPE_OVERHEAD_TOKENS
            + payload
            + self.leads.iter().map(lead_cost).sum::<usize>()
    }
}

/// Rank-based focus telemetry. Deliberately threshold-free: signals come
/// from candidate-pool membership and rank, not absolute score cutoffs —
/// cosine magnitudes aren't calibrated across queries or corpora. The
/// margin is advisory telemetry for the caller's own calibration, never a
/// server-side gate.
#[derive(Debug, Clone, Serialize)]
pub struct FocusReport {
    pub brain: BrainName,
    /// `leading` — the focus brain holds the top blended score;
    /// `trailing` — it surfaced candidates but another brain scored higher;
    /// `absent` — it put nothing in the candidate pool at all.
    pub signal: &'static str,
    pub score: Option<f32>,
    pub best_other: Option<BrainName>,
    pub best_other_score: Option<f32>,
    /// `score − best_other_score` when both exist.
    pub margin: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThinkResponse {
    pub results: Vec<Envelope>,
    pub truncated: bool,
    /// Rank offset to pass back as `offset` for the next page.
    pub next_offset: Option<usize>,
    /// Per-brain coverage: best blended score per attached brain.
    pub coverage: BTreeMap<BrainName, f32>,
    /// Present iff the caller named a `focus_brain`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<FocusReport>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_serializes_as_a_typed_pointer_with_a_flattened_payload() {
        let b = BrainName::parse("plan/foo").unwrap();
        let ptr = Pointer::parse("plan/foo:E1#2").unwrap();
        let e = Envelope {
            pointer: ptr.clone(),
            brain: b.clone(),
            answered_by: "semantic",
            score: 0.5,
            cost: 0,
            excerpt: "hello world".into(),
            follow: Follow {
                pointer: Pointer::parse("plan/foo:E1").unwrap(),
                views: vec!["record"],
            },
            leads: vec![],
            payload: Payload::Chunk {
                record: Pointer::parse("plan/foo:E1").unwrap(),
                title: "t".into(),
                kind: "fact".into(),
                topics: vec![],
                confidence: 0.7,
                stale: false,
                raw: false,
                needs_evidence: false,
                breadcrumb: String::new(),
                chunk_index: 2,
            },
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["ref"], "plan/foo:E1#2");
        assert_eq!(v["source"], "chunk");
        assert_eq!(e.source(), "chunk");
        assert_eq!(v["record"], "plan/foo:E1");
        assert_eq!(v["follow"]["ref"], "plan/foo:E1");
        assert_eq!(v["brain"], "plan/foo");
        assert_eq!(e.title(), "t");
        assert_eq!(e.record().unwrap().to_string(), "plan/foo:E1");
        assert!(e.compute_cost() >= ENVELOPE_OVERHEAD_TOKENS);

        let r = Envelope {
            pointer: Pointer::item(b.clone(), 7),
            brain: b,
            answered_by: "semantic",
            score: 0.1,
            cost: 0,
            excerpt: String::new(),
            follow: Follow {
                pointer: Pointer::parse("plan/foo:items:7").unwrap(),
                views: vec![],
            },
            leads: vec![],
            payload: Payload::Row {
                collection: "items".into(),
                key: "7".into(),
                title: "task".into(),
                row: serde_json::json!({ "id": 7, "status": "open" }),
                projection_stale: Some(false),
            },
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["source"], "row");
        assert_eq!(r.source(), "row");
        assert_eq!(v["ref"], "plan/foo:items:7");
        assert_eq!(v["row"]["status"], "open");
        assert!(r.is_row() && r.record().is_none());
    }
}
