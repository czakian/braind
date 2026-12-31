//! The think response shape (DESIGN-v1 §8.2): every result is a TYPED
//! POINTER into a backing source, with a common header and a payload that
//! is specific to the source. The agent never guesses whether a hit is a
//! paragraph or a row — `source` says, and `follow` names the next step.

use std::collections::BTreeMap;

use brain_core::chunk::{AccountingMode, ContentClass, TokenCounter};
use brain_core::{BrainName, Pointer, ViewQuery};
use brain_store::QueryResult;
use serde::Serialize;

/// Structural overhead charged per envelope on top of its excerpt and
/// leads — keys, pointer, score, hints. Recalibrated in M1 from M0
/// envelope-cost data: repeated ref/brain/follow fields alone averaged
/// 18.5 est-tokens/envelope (1721/93) inside the old flat 60, and fixed
/// JSON keys price at the JSON factor under corrected accounting;
/// 140 covered the first measured serialised-recount diff; the F5
/// real-tokenizer contract then measured real-minus-charged, above that
/// 140, up to +217/envelope (navigation), +181 (routing), +100
/// (CJK+JSON), and the owner decision recorded in
/// docs/IMPROVEMENT-MILESTONES.md (M1) recalibrated the charge to 224.
/// The 84 added tokens do not cover all of that drift: see the residuals
/// and the normative bound in
/// crates/brain-evals/tests/real_tokenizer_contract.rs.
/// The default page budget scales with the page size from this charge,
/// so a page of ordinary chunks still holds every result asked for.
pub const ENVELOPE_OVERHEAD_TOKENS: usize = 224;
pub const LEGACY_ENVELOPE_OVERHEAD_TOKENS: usize = 60;

/// Overhead charged for the active accounting mode: legacy rollback
/// must reproduce the pre-M1 60-token flat charge byte-for-byte.
pub fn envelope_overhead_tokens() -> usize {
    match AccountingMode::from_env() {
        AccountingMode::LegacyEst => LEGACY_ENVELOPE_OVERHEAD_TOKENS,
        AccountingMode::Corrected => ENVELOPE_OVERHEAD_TOKENS,
    }
}

/// Backlinks are derived by scanning every record, so a heavily-referenced
/// record could otherwise emit unboundedly many leads and blow the envelope
/// budget. Capped like topic neighbors — the full set is one hop away.
pub const MAX_BACKLINKS: usize = 5;
pub const MAX_TOPIC_NEIGHBORS: usize = 3;
/// M3 bound on lead `note` prose: at most this many chars (the last is
/// an ellipsis when cut). `kind` and `target` are never trimmed.
pub const MAX_LEAD_NOTE_CHARS: usize = 80;

/// Trim a lead note to [`MAX_LEAD_NOTE_CHARS`] on a char boundary.
pub fn bounded_lead_note(note: &str) -> String {
    if note.chars().count() <= MAX_LEAD_NOTE_CHARS {
        return note.to_string();
    }
    let cut: String = note.chars().take(MAX_LEAD_NOTE_CHARS - 1).collect();
    format!("{cut}…")
}

/// Drop duplicate leads (same kind + target) keeping the first; a
/// target string embeds its brain, so pointers from different brains
/// never merge.
pub fn dedupe_leads(leads: Vec<Lead>) -> Vec<Lead> {
    let mut seen = std::collections::HashSet::new();
    leads
        .into_iter()
        .filter(|l| seen.insert((l.kind, l.target.clone())))
        .collect()
}

/// M3 view-echo mode: hashed (default) carries only `query_ref` on a
/// search envelope; `BRAIND_VIEW_ECHO=full` restores the full query
/// echo for one release (rollback).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewEchoMode {
    #[default]
    Hashed,
    Full,
}

impl ViewEchoMode {
    pub fn from_env() -> Self {
        match std::env::var("BRAIND_VIEW_ECHO").as_deref() {
            Ok("full") | Ok("echo") => Self::Full,
            _ => Self::Hashed,
        }
    }
}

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
    TokenCounter::count_accounted(&lead.target) + TokenCounter::count_accounted(&lead.note) + 2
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
        /// Full query echo — only in `BRAIND_VIEW_ECHO=full` compat
        /// mode (M3). Hashed mode omits it; follow returns it whole.
        #[serde(skip_serializing_if = "Option::is_none")]
        query: Option<ViewQuery>,
        /// Stable hash of the query (`brain_core::query_ref`): the
        /// search-envelope reference an agent passes back on follow.
        query_ref: String,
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
            Payload::Row { row, .. } => {
                TokenCounter::count_accounted_as(&row.to_string(), ContentClass::Json)
            }
            Payload::Chunk { .. } => 0,
            Payload::View {
                query,
                query_ref,
                result,
                error,
                ..
            } => {
                // Full mode echoes (and charges) the whole query; hashed
                // mode charges only the short reference.
                query.as_ref().map_or_else(
                    || TokenCounter::count_accounted_as(query_ref, ContentClass::Json),
                    |q| {
                        TokenCounter::count_accounted_as(
                            &serde_json::to_string(q).unwrap_or_default(),
                            ContentClass::Json,
                        )
                    },
                ) + result.as_ref().map_or(0, |r| {
                    TokenCounter::count_accounted_as(
                        &serde_json::to_string(r).unwrap_or_default(),
                        ContentClass::Json,
                    )
                }) + error.as_deref().map_or(0, TokenCounter::count_accounted)
            }
        };
        TokenCounter::count_accounted(&self.excerpt)
            + envelope_overhead_tokens()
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

/// M9 abstention mode: `BRAIND_ABSTENTION=on` enables the typed
/// shadowed/tombstoned-only signal on think pages (opt-in, §3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AbstentionMode {
    On,
    #[default]
    Off,
}

impl AbstentionMode {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("on") | Some("abstention") | Some("1") | Some("true") => Self::On,
            _ => Self::Off,
        }
    }
    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_ABSTENTION").ok().as_deref())
    }
    pub fn enabled(self) -> bool {
        self == Self::On
    }
}

/// M9 typed abstention signal: the query matched only shadowed and/or
/// tombstoned versions, so there is no current record to return. Carried
/// on the response instead of surfacing stale text as if current.
#[derive(Debug, Clone, Serialize)]
pub struct AbstentionSignal {
    /// `shadowed_only` | `tombstoned_only` | `shadowed_and_tombstoned`
    pub reason: &'static str,
    /// Record pointers whose only matching versions are not current.
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThinkResponse {
    pub results: Vec<Envelope>,
    /// More matched than this page holds: it ended at `n` or the budget,
    /// or the candidate pool was too small to rank every match.
    pub truncated: bool,
    /// Rank offset to pass back as `offset` for the next page. Absent on a
    /// truncated page when the rest lies outside the candidate pool: only a
    /// narrower query or filter reaches it.
    pub next_offset: Option<usize>,
    /// Per-brain coverage: best blended score per attached brain.
    pub coverage: BTreeMap<BrainName, f32>,
    /// M5 per-channel candidate accounting (dense/sparse counts entering
    /// the pool); empty on exact/`where`-only pages.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, usize>,
    /// Present iff the caller named a `focus_brain`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<FocusReport>,
    /// M9: the as-of instant this page was answered at (RFC3339), present
    /// only on point-in-time pages — default pages stay byte-identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,
    /// M9: typed abstention signal (flag-gated), present only when the
    /// query matched solely shadowed/tombstoned versions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abstention: Option<AbstentionSignal>,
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
        assert!(e.compute_cost() >= envelope_overhead_tokens());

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

    // M9 contract: default pages omit as_of/abstention entirely
    // (byte-identical to pre-M9); point-in-time pages carry as_of.
    #[test]
    fn think_response_m9_fields_only_when_set() {
        let base = ThinkResponse {
            results: vec![],
            truncated: false,
            next_offset: None,
            coverage: BTreeMap::new(),
            channels: BTreeMap::new(),
            focus: None,
            as_of: None,
            abstention: None,
        };
        let v = serde_json::to_value(&base).unwrap();
        assert!(v.get("as_of").is_none() && v.get("abstention").is_none());
        let mut pit = base.clone();
        pit.as_of = Some("2024-03-01T00:00:00+00:00".into());
        pit.abstention = Some(AbstentionSignal {
            reason: "tombstoned_only",
            refs: vec!["b:e1".into()],
        });
        let v = serde_json::to_value(&pit).unwrap();
        assert_eq!(v["as_of"], "2024-03-01T00:00:00+00:00");
        assert_eq!(v["abstention"]["reason"], "tombstoned_only");
        assert_eq!(AbstentionMode::parse(None), AbstentionMode::Off);
        assert_eq!(AbstentionMode::parse(Some("on")), AbstentionMode::On);
        assert_eq!(AbstentionMode::parse(Some("off")), AbstentionMode::Off);
    }

    fn chunk_env(excerpt: String) -> Envelope {
        let b = BrainName::parse("plan/foo").unwrap();
        Envelope {
            pointer: Pointer::parse("plan/foo:E1#0").unwrap(),
            brain: b.clone(),
            answered_by: "semantic",
            score: 0.5,
            cost: 0,
            excerpt,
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
                chunk_index: 0,
            },
        }
    }

    // M1 contract: charged cost recounts the serialised envelope within
    // the recalibrated overhead allowance, and CJK pricing is corrected.
    #[test]
    fn cost_recounts_serialised_envelope_within_overhead() {
        for excerpt in [
            "hello world, plain prose excerpt".to_string(),
            "向量检索系统必须在查询时返回最相关的文档片段，而不是仅仅依赖关键词匹配。".repeat(4),
            "{\"columns\":[\"id\"],\"rows\":[[1]]}".to_string(),
        ] {
            let mut e = chunk_env(excerpt);
            e.cost = e.compute_cost();
            let serialised = serde_json::to_string(&e).unwrap();
            let recount = if AccountingMode::from_env() == AccountingMode::LegacyEst {
                brain_core::chunk::est_tokens(&serialised)
            } else {
                brain_core::chunk::TokenCounter::count_as(
                    &serialised,
                    brain_core::chunk::ContentClass::Json,
                )
            };
            let diff = (e.cost as i64 - recount as i64).unsigned_abs() as usize;
            assert!(
                diff <= envelope_overhead_tokens() + 32,
                "cost {} vs recount {} diff {diff}",
                e.cost,
                recount
            );
            assert!(e.cost >= envelope_overhead_tokens());
        }
        if AccountingMode::from_env() == AccountingMode::LegacyEst {
            // Legacy parity: excerpt est_tokens + flat 60.
            let cjk = chunk_env("向量检索".repeat(50));
            let legacy = brain_core::chunk::est_tokens(&cjk.excerpt);
            assert_eq!(cjk.compute_cost(), legacy + LEGACY_ENVELOPE_OVERHEAD_TOKENS);
        } else {
            // Adversarial CJK: corrected cost must exceed legacy est cost.
            let cjk = chunk_env("向量检索".repeat(50));
            let legacy = brain_core::chunk::est_tokens(&cjk.excerpt);
            assert!(cjk.compute_cost() > legacy + ENVELOPE_OVERHEAD_TOKENS);
        }
    }

    #[test]
    fn view_payload_json_is_priced_as_json() {
        let b = BrainName::parse("plan/foo").unwrap();
        let e = Envelope {
            pointer: Pointer::parse("plan/foo:V1").unwrap(),
            brain: b.clone(),
            answered_by: "semantic",
            score: 0.5,
            cost: 0,
            excerpt: String::new(),
            follow: Follow {
                pointer: Pointer::parse("plan/foo:V1").unwrap(),
                views: vec!["result"],
            },
            leads: vec![],
            payload: Payload::View {
                record: Pointer::parse("plan/foo:V1").unwrap(),
                title: "v".into(),
                topics: vec![],
                query: Some(brain_core::ViewQuery {
                    brain: Some("plan/foo".into()),
                    sql: "SELECT 1".into(),
                    params: vec![],
                }),
                query_ref: brain_core::query_ref(&brain_core::ViewQuery {
                    brain: Some("plan/foo".into()),
                    sql: "SELECT 1".into(),
                    params: vec![],
                }),
                result: None,
                clipped: false,
                error: None,
            },
        };
        // JSON-classed query echo costs more than chars/4 alone.
        assert!(e.compute_cost() > envelope_overhead_tokens());
        if AccountingMode::from_env() != AccountingMode::LegacyEst {
            let q = serde_json::to_string(&brain_core::ViewQuery {
                brain: Some("plan/foo".into()),
                sql: "SELECT 1".into(),
                params: vec![],
            })
            .unwrap();
            let expected = (brain_core::chunk::est_tokens(&q) as f64 * 1.891).ceil() as usize;
            assert!(
                e.compute_cost() >= envelope_overhead_tokens() + expected - 2,
                "JSON query under-priced: {} vs expected>={expected}",
                e.compute_cost()
            );
        }
    }

    fn view_env(query: Option<brain_core::ViewQuery>) -> Envelope {
        let b = BrainName::parse("plan/foo").unwrap();
        let full = brain_core::ViewQuery {
            brain: Some("plan/foo".into()),
            sql: "SELECT id, title FROM items WHERE status = ?1".into(),
            params: vec![serde_json::json!("open")],
        };
        Envelope {
            pointer: Pointer::parse("plan/foo:V1").unwrap(),
            brain: b.clone(),
            answered_by: "semantic",
            score: 0.5,
            cost: 0,
            excerpt: String::new(),
            follow: Follow {
                pointer: Pointer::parse("plan/foo:V1").unwrap(),
                views: vec!["result"],
            },
            leads: vec![],
            payload: Payload::View {
                record: Pointer::parse("plan/foo:V1").unwrap(),
                title: "v".into(),
                topics: vec![],
                query_ref: brain_core::query_ref(&full),
                query,
                result: None,
                clipped: false,
                error: None,
            },
        }
    }

    // M3 contract: hashed mode omits the query echo but carries its
    // stable ref; full (compat) mode echoes it. Both shapes parse as
    // JSON with the pointer fields intact, and hashed costs less.
    #[test]
    fn hashed_view_omits_query_echo_full_mode_restores_it() {
        let hashed = view_env(None);
        let v = serde_json::to_value(&hashed).unwrap();
        assert!(v.get("query").is_none(), "{v}");
        assert_eq!(v["query_ref"].as_str().unwrap().len(), 20);
        assert_eq!(v["ref"], "plan/foo:V1");
        assert_eq!(v["follow"]["ref"], "plan/foo:V1");
        let full = view_env(Some(brain_core::ViewQuery {
            brain: Some("plan/foo".into()),
            sql: "SELECT id, title FROM items WHERE status = ?1".into(),
            params: vec![serde_json::json!("open")],
        }));
        let v = serde_json::to_value(&full).unwrap();
        assert_eq!(
            v["query"]["sql"],
            "SELECT id, title FROM items WHERE status = ?1"
        );
        assert!(full.compute_cost() > hashed.compute_cost());
        // Empty/unknown brain negatives keep pointer grammar intact.
        assert!(Pointer::parse(v["ref"].as_str().unwrap()).is_ok());
    }

    #[test]
    fn lead_notes_are_bounded_and_leads_dedupe_without_merging_brains() {
        let long = "x".repeat(200);
        let trimmed = bounded_lead_note(&long);
        assert_eq!(trimmed.chars().count(), MAX_LEAD_NOTE_CHARS);
        assert!(trimmed.ends_with('…'));
        assert_eq!(bounded_lead_note("short"), "short");
        // CJK notes trim on a char boundary, not a byte boundary.
        assert_eq!(
            bounded_lead_note(&"向".repeat(100)).chars().count(),
            MAX_LEAD_NOTE_CHARS
        );
        let leads = vec![
            Lead {
                kind: "link",
                target: "a:E1".into(),
                note: "r".into(),
            },
            Lead {
                kind: "link",
                target: "a:E1".into(),
                note: "dup".into(),
            },
            Lead {
                kind: "link",
                target: "b:E1".into(),
                note: "other brain".into(),
            },
            Lead {
                kind: "backlink",
                target: "a:E1".into(),
                note: "other kind".into(),
            },
        ];
        let out = dedupe_leads(leads);
        assert_eq!(out.len(), 3);
        assert!(out.iter().any(|l| l.target == "b:E1"));
    }
}
