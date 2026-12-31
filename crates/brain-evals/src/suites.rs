//! The two daemon-level eval suites (DESIGN-v1 §11, P5): **navigation** —
//! a detail question must land in the right chapter via snippet → context
//! → summary — and **routing** — mixed questions must each be answered from
//! the right plane. Both run the real daemon in-process through its wire
//! verbs (`tools::dispatch`), so they measure exactly what an agent gets:
//! citation resolution, projections, generated descriptors and all.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The daemon under evaluation, in a throwaway home.
struct Daemon {
    state: Arc<AppState>,
    _home: tempfile::TempDir,
}

const SESSION: &str = "eval";

impl Daemon {
    fn open() -> Self {
        let embedder = Arc::new(HashEmbedder::new(64));
        Self::open_with(embedder.clone(), embedder)
    }

    fn open_with(embedder: Arc<dyn Embedder>, encoder: Arc<dyn LateInteractionEncoder>) -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let mut config = Config::default();
        config.origin.user = Some("evals".into());
        config.origin.host = Some("local".into());
        let state = AppState::open(BraindHome::new(home.path()), config, embedder, encoder)
            .expect("open daemon state");
        Daemon { state, _home: home }
    }

    /// One wire call; a refusal is a broken fixture or harness, never a
    /// score, so it aborts loudly.
    async fn call(&self, tool: &str, args: Value) -> Value {
        match braind::tools::dispatch(&self.state, SESSION, tool, args.clone()).await {
            Ok(v) => v,
            Err(e) => panic!("brain-evals: {tool} {args} refused: {e}"),
        }
    }
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Vec<T> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad line: {e}\n{l}")))
        .collect()
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> T {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad {}: {e}", path.display()))
}

fn rate(hits: impl Iterator<Item = bool>) -> f64 {
    let (mut n, mut ok) = (0usize, 0usize);
    for h in hits {
        n += 1;
        ok += h as usize;
    }
    if n == 0 {
        f64::NAN
    } else {
        ok as f64 / n as f64
    }
}

// ── navigation ──────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Chapter {
    heading: String,
    title: String,
    summary: String,
}

#[derive(Deserialize)]
struct BookMeta {
    title: String,
    summary_title: String,
    summary: String,
}

#[derive(Deserialize)]
struct Summaries {
    book: BookMeta,
    chapters: Vec<Chapter>,
}

#[derive(Deserialize)]
struct NavQuery {
    id: String,
    query: String,
    chapter: String,
    phrase: String,
}

#[derive(Debug, Serialize)]
pub struct NavResult {
    pub id: String,
    /// The first book snippet on the page sits in the right chapter.
    pub snippet: bool,
    /// Its context view shows the detail asked about.
    pub context: bool,
    /// Its first backlink is the right chapter's summary.
    pub summary: bool,
}

#[derive(Debug, Serialize)]
pub struct NavReport {
    pub snippet: f64,
    pub context: f64,
    pub summary: f64,
    /// All three steps, the gated number.
    pub navigated: f64,
    pub per_query: Vec<NavResult>,
}

/// Snippets considered "the hit": the first book chunk within this rank.
const NAV_RANK: usize = 5;

pub async fn navigation(fixtures: &Path) -> NavReport {
    let dir = fixtures.join("navigation");
    let book = std::fs::read_to_string(dir.join("book.md")).expect("book.md");
    let meta: Summaries = read_json(&dir.join("summaries.json"));
    let queries: Vec<NavQuery> = read_jsonl(&dir.join("queries.jsonl"));
    let d = Daemon::open();
    d.call(
        "attach",
        json!({ "brains": ["book"], "create": true, "write": "book",
                "description": "a keeper's manual" }),
    )
    .await;

    // The source, then a summary layer grounded in its chunk ranges.
    let learned = d
        .call(
            "learn",
            json!({ "title": meta.book.title, "kind": "source", "body": book, "tier": "seed" }),
        )
        .await;
    let book_ref = learned["ref"].as_str().unwrap().to_string();
    let outline = d
        .call(
            "think",
            json!({ "ref": book_ref, "view": "outline", "budget_tokens": 100000 }),
        )
        .await;
    let mut summary_refs: Vec<(String, String)> = Vec::new();
    for ch in &meta.chapters {
        let spans: Vec<(i64, i64)> = outline["sections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["breadcrumb"].as_str().unwrap_or("").contains(&ch.heading))
            .map(|s| (s["start"].as_i64().unwrap(), s["end"].as_i64().unwrap()))
            .collect();
        let start =
            spans.iter().map(|s| s.0).min().unwrap_or_else(|| {
                panic!("chapter {:?} not in the outline: {outline}", ch.heading)
            });
        let end = spans.iter().map(|s| s.1).max().unwrap();
        let s = d
            .call(
                "learn",
                json!({ "title": ch.title, "kind": "insight", "body": ch.summary, "strict": true,
                        "evidence": [{ "type": "record", "ref": format!("{book_ref}#{start}-{end}") }] }),
            )
            .await;
        summary_refs.push((ch.heading.clone(), s["ref"].as_str().unwrap().to_string()));
    }
    d.call(
        "learn",
        json!({ "title": meta.book.summary_title, "kind": "insight", "body": meta.book.summary,
                "strict": true,
                "evidence": summary_refs.iter().map(|(_, r)| json!({ "type": "record", "ref": r })).collect::<Vec<_>>() }),
    )
    .await;

    let mut per_query = Vec::new();
    for q in &queries {
        let page = d.call("think", json!({ "query": q.query, "n": 10 })).await;
        let hit = page["results"]
            .as_array()
            .unwrap()
            .iter()
            .take(NAV_RANK)
            .find(|e| e["source"] == "chunk" && e["record"] == book_ref.as_str())
            .cloned();
        let gold = summary_refs
            .iter()
            .find(|(h, _)| h == &q.chapter)
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| panic!("{}: no chapter {:?}", q.id, q.chapter));
        let (snippet, context, summary) = match hit {
            None => (false, false, false),
            Some(hit) => {
                let snippet = hit["breadcrumb"]
                    .as_str()
                    .unwrap_or("")
                    .contains(&q.chapter);
                let ctx = d
                    .call("think", json!({ "ref": hit["ref"], "view": "context" }))
                    .await;
                let context = ctx["chunks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["text"].as_str().unwrap_or("").contains(&q.phrase));
                let first_backlink = hit["leads"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|l| l["kind"] == "backlink")
                    .and_then(|l| l["target"].as_str().map(str::to_string));
                (
                    snippet,
                    context,
                    first_backlink.as_deref() == Some(gold.as_str()),
                )
            }
        };
        per_query.push(NavResult {
            id: q.id.clone(),
            snippet,
            context,
            summary,
        });
    }
    NavReport {
        snippet: rate(per_query.iter().map(|r| r.snippet)),
        context: rate(per_query.iter().map(|r| r.context)),
        summary: rate(per_query.iter().map(|r| r.summary)),
        navigated: rate(
            per_query
                .iter()
                .map(|r| r.snippet && r.context && r.summary),
        ),
        per_query,
    }
}

// ── routing ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct RouteRecord {
    title: String,
    kind: String,
    body: String,
}

#[derive(Deserialize)]
struct RouteItem {
    title: String,
    description: String,
    status: String,
}

#[derive(Deserialize)]
struct RouteDoc {
    key: String,
    body: Value,
}

#[derive(Deserialize)]
struct RouteCollection {
    name: String,
    description: String,
    schema: Value,
    docs: Vec<RouteDoc>,
}

#[derive(Deserialize)]
struct RouteView {
    title: String,
    body: String,
    query: Value,
}

#[derive(Deserialize)]
struct RouteCorpus {
    knowledge_brain: String,
    plan_brain: String,
    records: Vec<RouteRecord>,
    items: Vec<RouteItem>,
    collections: Vec<RouteCollection>,
    views: Vec<RouteView>,
}

#[derive(Deserialize)]
struct RouteQuery {
    id: String,
    query: String,
    #[serde(default, rename = "where")]
    selection: Option<Value>,
    /// `knowledge` (a record answers) or `exact` (a row or a view does).
    plane: String,
    title: String,
}

#[derive(Debug, Serialize)]
pub struct RouteResult {
    pub id: String,
    /// The top result comes from the expected plane.
    pub plane: bool,
    /// The expected answer is within the top three.
    pub answer: bool,
    /// The first results as `source: title`, for diagnosing a miss.
    pub top: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RouteReport {
    pub plane: f64,
    pub answer: f64,
    /// Both, the gated number.
    pub routed: f64,
    pub per_query: Vec<RouteResult>,
}

const ROUTE_RANK: usize = 3;

pub async fn routing(fixtures: &Path) -> RouteReport {
    let dir = fixtures.join("routing");
    let corpus: RouteCorpus = read_json(&dir.join("corpus.json"));
    let queries: Vec<RouteQuery> = read_jsonl(&dir.join("queries.jsonl"));
    let d = Daemon::open();
    let (kb, pb) = (&corpus.knowledge_brain, &corpus.plan_brain);
    d.call(
        "attach",
        json!({ "brains": [kb], "create": true, "write": kb, "description": "project knowledge" }),
    )
    .await;
    d.call(
        "attach",
        json!({ "brains": [pb], "create": true, "description": "the plan's exact state" }),
    )
    .await;
    for r in &corpus.records {
        d.call(
            "learn",
            json!({ "title": r.title, "kind": r.kind, "body": r.body }),
        )
        .await;
    }
    for it in &corpus.items {
        let added = d
            .call(
                "plan",
                json!({ "brain": pb, "op": "add", "item_type": "task",
                        "title": it.title, "description": it.description }),
            )
            .await;
        if it.status != "open" {
            d.call(
                "plan",
                json!({ "brain": pb, "op": "update", "id": added["id"], "status": it.status }),
            )
            .await;
        }
    }
    for c in &corpus.collections {
        d.call(
            "state",
            json!({ "brain": pb, "op": "declare", "collection": c.name,
                    "schema": c.schema, "description": c.description }),
        )
        .await;
        for doc in &c.docs {
            d.call(
                "state",
                json!({ "brain": pb, "op": "put", "collection": c.name,
                        "key": doc.key, "body": doc.body }),
            )
            .await;
        }
    }
    for v in &corpus.views {
        d.call(
            "learn",
            json!({ "brain": pb, "title": v.title, "kind": "view", "body": v.body,
                    "query": v.query }),
        )
        .await;
    }

    let mut per_query = Vec::new();
    for q in &queries {
        let mut args = json!({ "query": q.query, "n": 10 });
        if let Some(w) = &q.selection {
            args["where"] = w.clone();
        }
        let page = d.call("think", args).await;
        let results = page["results"].as_array().unwrap();
        let top_source = results
            .first()
            .and_then(|e| e["source"].as_str())
            .map(str::to_string);
        let plane = match (q.plane.as_str(), top_source.as_deref()) {
            ("knowledge", Some("chunk")) => true,
            ("exact", Some("row" | "view")) => true,
            ("knowledge" | "exact", _) => false,
            (other, _) => panic!("{}: unknown plane {other:?}", q.id),
        };
        // The answer is on the page when an envelope IS it, or a view's
        // live result carries it — what the agent reads either way.
        let answer = results.iter().take(ROUTE_RANK).any(|e| {
            e["title"] == q.title.as_str()
                || e["result"]["rows"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .filter_map(Value::as_array)
                        .flatten()
                        .any(|cell| cell == q.title.as_str())
                })
        });
        per_query.push(RouteResult {
            id: q.id.clone(),
            plane,
            answer,
            top: results
                .iter()
                .take(ROUTE_RANK)
                .map(|e| {
                    format!(
                        "{}: {}",
                        e["source"].as_str().unwrap_or("?"),
                        e["title"].as_str().unwrap_or("?")
                    )
                })
                .collect(),
        });
    }
    RouteReport {
        plane: rate(per_query.iter().map(|r| r.plane)),
        answer: rate(per_query.iter().map(|r| r.answer)),
        routed: rate(per_query.iter().map(|r| r.plane && r.answer)),
        per_query,
    }
}

// ── temporal (M9 memory-behaviour, LongMemEval-mapped) ─────────────────

#[derive(Deserialize)]
struct TemporalCase {
    id: String,
    category: String,
    #[serde(default)]
    expect: String,
    title: String,
    old_body: String,
    new_body: String,
    query_old: String,
    query_new: String,
    old_marker: String,
    new_marker: String,
}

#[derive(Debug, Serialize)]
pub struct TemporalResult {
    pub id: String,
    pub category: String,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct TemporalReport {
    pub knowledge_update: f64,
    pub abstention: f64,
    pub temporal: f64,
    pub per_case: Vec<TemporalResult>,
}

fn top_has(page: &Value, marker: &str) -> bool {
    page["results"]
        .as_array()
        .and_then(|rs| rs.first())
        .is_some_and(|e| e["excerpt"].as_str().unwrap_or("").contains(marker))
}

fn excerpt_has(page: &Value, marker: &str) -> bool {
    page["results"].as_array().is_some_and(|rs| {
        rs.iter()
            .any(|e| e["excerpt"].as_str().unwrap_or("").contains(marker))
    })
}

/// RAII guard for the abstention flag: restored on drop, panic included.
struct AbstentionEnv;
impl AbstentionEnv {
    fn on() -> Self {
        std::env::set_var("BRAIND_ABSTENTION", "on");
        AbstentionEnv
    }
}
impl Drop for AbstentionEnv {
    fn drop(&mut self) {
        std::env::remove_var("BRAIND_ABSTENTION");
    }
}

pub async fn temporal(fixtures: &Path) -> TemporalReport {
    let cases: Vec<TemporalCase> = read_jsonl(&fixtures.join("temporal/cases.jsonl"));
    // Daemon-level negatives (once): malformed as_of and as_of+ref refuse.
    {
        let d = Daemon::open();
        d.call(
            "attach",
            json!({ "brains": ["temporal"], "create": true, "write": "temporal", "description": "temporal fixture" }),
        )
        .await;
        for bad in [
            json!({ "query": "x", "as_of": "not-a-timestamp" }),
            json!({ "ref": "temporal:missing", "as_of": "2024-01-01T00:00:00Z" }),
        ] {
            let refused = braind::tools::dispatch(&d.state, SESSION, "think", bad.clone()).await;
            assert!(refused.is_err(), "negative think {bad} must refuse loudly");
        }
    }
    let mut per_case = Vec::new();
    for c in &cases {
        let d = Daemon::open();
        d.call(
            "attach",
            json!({ "brains": ["temporal"], "create": true, "write": "temporal", "description": "temporal fixture" }),
        )
        .await;
        let learned = d
            .call(
                "learn",
                json!({ "title": c.title, "kind": "fact", "body": c.old_body }),
            )
            .await;
        let r#ref = learned["ref"].as_str().unwrap().to_string();
        // Distractors: ranking must find the target among other records.
        for (t, b) in [
            (
                "garden watering note",
                "water the garden plants on sunny mornings",
            ),
            (
                "travel packing note",
                "pack warm layers for mountain travel trips",
            ),
        ] {
            d.call("learn", json!({ "title": t, "kind": "fact", "body": b }))
                .await;
        }
        let after_v1 = chrono::Utc::now().to_rfc3339();
        let passed = match c.category.as_str() {
            "knowledge_update" | "temporal" => {
                d.call(
                    "relearn",
                    json!({ "ref": r#ref, "reason": "fixture update",
                            "changes": { "body": c.new_body } }),
                )
                .await;
                let current = d
                    .call("think", json!({ "query": c.query_new, "n": 5 }))
                    .await;
                let old = d
                    .call(
                        "think",
                        json!({ "query": c.query_old, "n": 5, "as_of": after_v1 }),
                    )
                    .await;
                let chain = d
                    .call("think", json!({ "ref": r#ref, "view": "chain" }))
                    .await;
                let versions = chain["versions"].as_array().cloned().unwrap_or_default();
                let intervals_ok = versions.len() == 2
                    && versions[0]["valid_to"] == versions[1]["valid_from"]
                    && versions[1]["valid_to"].is_null();
                let stale_ok = old["results"].as_array().is_some_and(|rs| {
                    rs.iter().any(|e| {
                        e["excerpt"].as_str().unwrap_or("").contains(&c.old_marker)
                            && e["stale"] == true
                    })
                });
                let base = top_has(&current, &c.new_marker)
                    && !excerpt_has(&current, &c.old_marker)
                    && top_has(&old, &c.old_marker)
                    && old["as_of"].as_str().is_some()
                    && stale_ok
                    && intervals_ok;
                if c.category == "temporal" {
                    // Distinct temporal arm: before the record existed is
                    // empty; as of now answers with the current version.
                    let before = d
                        .call(
                            "think",
                            json!({ "query": c.query_old, "n": 5, "as_of": "2000-01-01T00:00:00Z" }),
                        )
                        .await;
                    let now_page = d
                        .call(
                            "think",
                            json!({ "query": c.query_new, "n": 5, "as_of": chrono::Utc::now().to_rfc3339() }),
                        )
                        .await;
                    base && before["results"].as_array().is_some_and(|rs| rs.is_empty())
                        && excerpt_has(&now_page, &c.new_marker)
                } else {
                    base
                }
            }
            "abstention" => {
                // Abstention is flag-gated at the daemon (BRAIND_ABSTENTION).
                let _env = AbstentionEnv::on();
                if c.expect == "tombstoned_only" {
                    d.call(
                        "forget",
                        json!({ "ref": r#ref, "reason": "fixture retire" }),
                    )
                    .await;
                } else if c.expect == "shadowed_only" {
                    d.call(
                        "relearn",
                        json!({ "ref": r#ref, "reason": "fixture update",
                                "changes": { "body": c.new_body } }),
                    )
                    .await;
                }
                let page = d
                    .call("think", json!({ "query": c.query_old, "n": 5 }))
                    .await;
                if c.expect == "none" {
                    // Negative control: a live record covers the query.
                    page.get("abstention").is_none() && excerpt_has(&page, &c.old_marker)
                } else {
                    // Tombstoned: the entity itself is gone. Shadowed: the
                    // current version may surface, but never the old text.
                    let absent = if c.expect == "tombstoned_only" {
                        page["results"].as_array().is_some_and(|rs| {
                            rs.iter()
                                .all(|e| e["record"].as_str() != Some(r#ref.as_str()))
                        })
                    } else {
                        !excerpt_has(&page, &c.old_marker)
                    };
                    absent
                        && page["abstention"]["reason"] == c.expect.as_str()
                        && page["abstention"]["refs"].as_array().is_some_and(|refs| {
                            refs.iter().any(|r| r.as_str() == Some(r#ref.as_str()))
                        })
                }
            }
            other => panic!("{}: unknown category {other:?}", c.id),
        };
        per_case.push(TemporalResult {
            id: c.id.clone(),
            category: c.category.clone(),
            passed,
        });
    }
    let rate_for = |cat: &str| {
        rate(
            per_case
                .iter()
                .filter(|r| r.category == cat)
                .map(|r| r.passed),
        )
    };
    TemporalReport {
        knowledge_update: rate_for("knowledge_update"),
        abstention: rate_for("abstention"),
        temporal: rate_for("temporal"),
        per_case,
    }
}

// ── lifecycle (M10 non-blocked core: forgetting selection + consolidation) ──

#[derive(Deserialize)]
struct LifecycleCase {
    id: String,
    kind: String,
    confidence: f32,
    utility: f32,
    age_days: f64,
    cited: bool,
    expect_faded: bool,
}

#[derive(Debug, Serialize)]
pub struct LifecycleResult {
    pub id: String,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct LifecycleReport {
    pub lifecycle: f64,
    pub per_case: Vec<LifecycleResult>,
}

/// M10 policy-core suite (frozen fixture). Owner decision 2026-12-11
/// (§6 Q3/Q6): time-based forgetting is OFF for all brain classes, so
/// this gates the invariant only: no candidate ever fades (aged
/// low-significance included), cited/protected never fade, and a
/// consolidation draft cites every source.
pub async fn lifecycle(fixtures: &Path) -> LifecycleReport {
    use brain_core::lifecycle::{
        evaluate_forgetting, plan_consolidation, ConsolidationSource, LifecycleCandidate,
    };
    use brain_core::{Kind, Tier};
    use std::collections::HashSet;
    let cases: Vec<LifecycleCase> = read_jsonl(&fixtures.join("lifecycle/cases.jsonl"));
    let kind_of = |s: &str| match s {
        "episode" => Kind::Episode,
        "fact" => Kind::Fact,
        "decision" => Kind::Decision,
        _ => panic!("unknown lifecycle kind {s}"),
    };
    let candidates: Vec<LifecycleCandidate> = cases
        .iter()
        .map(|c| LifecycleCandidate {
            id: c.id.clone(),
            kind: kind_of(&c.kind),
            tier: Tier::Learned,
            confidence: c.confidence,
            utility: c.utility,
            age_days: c.age_days,
            cited_or_referenced: c.cited,
            is_last_current: true,
            tombstone: false,
            superseded: false,
        })
        .collect();
    let decisions = evaluate_forgetting(&candidates);
    let none_faded = decisions.iter().all(|d| !d.faded);
    let mut per_case: Vec<LifecycleResult> = cases
        .iter()
        .map(|c| LifecycleResult {
            id: c.id.clone(),
            passed: none_faded
                && decisions
                    .iter()
                    .find(|d| d.id == c.id)
                    .is_some_and(|d| d.faded == c.expect_faded),
        })
        .collect();
    // Consolidation: draft cites every source; forgotten source labelled.
    let sources: Vec<ConsolidationSource> = cases
        .iter()
        .map(|c| ConsolidationSource {
            pointer: format!("eval:{}", c.id),
            title: c.id.clone(),
            body: format!("body {}", c.id),
        })
        .collect();
    let forgotten: HashSet<String> = ["eval:lf1".to_string()].into_iter().collect();
    let draft_ok = plan_consolidation("lifecycle summary", &sources, &forgotten).is_some_and(|d| {
        d.evidence.len() == sources.len() && d.dangling_sources == vec!["eval:lf1".to_string()]
    });
    per_case.push(LifecycleResult {
        id: "consolidation".into(),
        passed: draft_ok,
    });
    let passed = per_case.iter().filter(|r| r.passed).count() as f64;
    let total = per_case.len().max(1) as f64;
    LifecycleReport {
        lifecycle: passed / total,
        per_case,
    }
}

// ── portability (M11: Markdown round-trip + optional extraction) ────

#[derive(Deserialize)]
struct PortCase {
    id: String,
    title: String,
    body: String,
    query: String,
    marker: String,
    topic: String,
}

#[derive(Deserialize)]
struct PortExpected {
    expected_phrases: Vec<String>,
    precision_floor: f64,
    recall_floor: f64,
}

#[derive(Debug, Serialize)]
pub struct PortabilityResult {
    pub id: String,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct PortabilityReport {
    pub portability: f64,
    pub extraction_precision: f64,
    pub extraction_recall: f64,
    pub per_case: Vec<PortabilityResult>,
}

/// Current (latest, non-tombstoned) records of one brain as exportable
/// Markdown records, read from the real store.
async fn current_markdown(d: &Daemon, brain: &str) -> Vec<brain_core::MarkdownRecord> {
    let name = brain_store::BrainName::parse(brain).unwrap();
    let b = d.state.brain(&name).await.expect("open brain");
    let rows = b.knowledge.scan_records().await.expect("scan records");
    let mut latest: std::collections::HashMap<String, brain_store::RecordRow> =
        std::collections::HashMap::new();
    // Max rev per entity FIRST, then drop tombstoned latest versions:
    // skipping tombstones first would resurrect the pre-forget version.
    for r in rows {
        let e = latest
            .entry(r.entity_id.clone())
            .or_insert_with(|| r.clone());
        if r.rev > e.rev {
            *e = r;
        }
    }
    let mut out: Vec<_> = latest
        .into_values()
        .filter(|r| !r.tombstone)
        .map(|r| brain_core::MarkdownRecord {
            source_ref: Some(format!("{brain}:{}", r.entity_id)),
            title: r.title,
            kind: r.kind,
            topics: r.topics,
            tags: r.tags,
            evidence: serde_json::from_str(&r.evidence).unwrap_or_default(),
            body: r.body,
            confidence: Some(r.confidence),
            tier: Some(r.tier),
            links: r.links,
            created_at: Some(r.created_at),
            query: r.query,
        })
        .collect();
    out.sort_by(|a, b| a.title.cmp(&b.title));
    out
}

async fn import_via_learn(d: &Daemon, rec: &brain_core::MarkdownRecord) {
    d.call(
        "learn",
        json!({
            "title": rec.title, "kind": rec.kind, "body": rec.body,
            "topics": rec.topics, "tags": rec.tags,
            "confidence": rec.confidence, "tier": rec.tier,
            "links": rec.links,
            "query": rec.query.as_deref()
                .and_then(|q| serde_json::from_str::<Value>(q).ok()),
            "evidence": serde_json::to_value(&rec.evidence).unwrap(),
        }),
    )
    .await;
}

/// M11 suite (frozen fixture): round-trip equivalence through the
/// normal learn/relearn path, edit-updates-exactly-one, stale-export
/// conflict refusal, standards parity, and golden extraction
/// precision/recall with no persistence until an explicit learn.
pub async fn portability(fixtures: &Path) -> PortabilityReport {
    use brain_core::{
        export_markdown, extract_candidates, parse_markdown, plan_import, ExtractionConfig,
        ExtractionError, ImportPlan,
    };
    let cases: Vec<PortCase> = read_jsonl(&fixtures.join("portability/cases.jsonl"));
    let expected: PortExpected = read_json(&fixtures.join("portability/expected.json"));
    let doc = std::fs::read_to_string(fixtures.join("portability/document.txt"))
        .expect("read extraction document");
    let mut per_case: Vec<PortabilityResult> = Vec::new();

    // Source brain: learn the fixture records.
    let src = Daemon::open();
    src.call(
        "attach",
        json!({ "brains": ["porta"], "create": true, "write": "porta", "description": "portability fixture" }),
    )
    .await;
    for c in &cases {
        src.call(
            "learn",
            json!({ "title": c.title, "kind": "fact", "body": c.body, "topics": [c.topic] }),
        )
        .await;
    }
    let exported = current_markdown(&src, "porta").await;
    let files: Vec<String> = exported.iter().map(export_markdown).collect();

    // Round-trip into a fresh brain through learn; think equivalence.
    let dst = Daemon::open();
    dst.call(
        "attach",
        json!({ "brains": ["portb"], "create": true, "write": "portb", "description": "portability fresh" }),
    )
    .await;
    for f in &files {
        let (rec, _hash) = parse_markdown(f).expect("parse exported");
        import_via_learn(&dst, &rec).await;
    }
    for c in &cases {
        // Equivalence modulo new entity ids: source and fresh brain
        // answer the same query with the same excerpt text.
        let dst_page = dst.call("think", json!({ "query": c.query, "n": 5 })).await;
        let src_page = src.call("think", json!({ "query": c.query, "n": 5 })).await;
        per_case.push(PortabilityResult {
            id: c.id.clone(),
            passed: excerpt_has(&dst_page, &c.marker) && excerpt_has(&src_page, &c.marker),
        });
    }

    // Edit one file → import into source updates exactly that record.
    // The edit happens in the serialized Markdown text, as a human
    // editor would make it.
    let edited_idx = 0usize;
    let edited_text = files[edited_idx].replace(
        "backup window is bright cedar dawn daily",
        "the edited record body is gamma revised entirely",
    );
    let (edited, edited_hash) = parse_markdown(&edited_text).expect("parse edit");
    let cur_src = current_markdown(&src, "porta").await;
    let cur_for_edited = cur_src.iter().find(|r| r.source_ref == edited.source_ref);
    let plan_ok = matches!(
        plan_import(&edited, edited_hash.as_deref(), cur_for_edited),
        ImportPlan::Update { .. }
    );
    let edited_ref = edited.source_ref.clone().unwrap();
    src.call(
        "relearn",
        json!({ "ref": edited_ref, "reason": "markdown edit import",
                "changes": { "body": edited.body, "title": edited.title,
                             "topics": edited.topics, "tags": edited.tags,
                             "evidence": serde_json::to_value(&edited.evidence).unwrap(),
                             "confidence": edited.confidence, "links": edited.links,
                             "query": edited.query.as_deref()
                                .and_then(|q| serde_json::from_str::<Value>(q).ok()) } }),
    )
    .await;
    let chain = src
        .call("think", json!({ "ref": edited_ref, "view": "chain" }))
        .await;
    let chain_len = chain["versions"].as_array().map(|v| v.len()).unwrap_or(0);
    let mut others_ok = true;
    for c in cases.iter() {
        if c.title == edited.title {
            continue;
        }
        // Untouched records keep exactly one version and still answer.
        let other_ref = cur_src
            .iter()
            .find(|r| r.title == c.title)
            .and_then(|r| r.source_ref.clone())
            .unwrap_or_default();
        let ochain = src
            .call("think", json!({ "ref": other_ref, "view": "chain" }))
            .await;
        others_ok &= ochain["versions"].as_array().map(|v| v.len()) == Some(1);
        let page = src.call("think", json!({ "query": c.query, "n": 5 })).await;
        others_ok &= excerpt_has(&page, &c.marker);
    }
    // Edited body is retrievable under its new text.
    let edited_page = src
        .call(
            "think",
            json!({ "query": "gamma revised entirely", "n": 5 }),
        )
        .await;
    let edited_ok = excerpt_has(&edited_page, "gamma revised");
    per_case.push(PortabilityResult {
        id: "edit_updates_one".into(),
        passed: plan_ok && chain_len == 2 && others_ok && edited_ok,
    });

    // Conflict: the pre-edit export is now stale; planning refuses
    // naming the ref, and nothing is written (chain stays at 2).
    let (stale, stale_hash) = parse_markdown(&files[edited_idx]).expect("parse stale");
    let cur_now = current_markdown(&src, "porta").await;
    let cur_edited = cur_now.iter().find(|r| r.source_ref == stale.source_ref);
    let conflict_ok = match plan_import(&stale, stale_hash.as_deref(), cur_edited) {
        ImportPlan::Conflict { target_ref, .. } => target_ref == edited_ref,
        _ => false,
    };
    let chain2 = src
        .call("think", json!({ "ref": edited_ref, "view": "chain" }))
        .await;
    per_case.push(PortabilityResult {
        id: "conflict_refused".into(),
        passed: conflict_ok && chain2["versions"].as_array().map(|v| v.len()).unwrap_or(0) == 2,
    });

    // Tombstone: forgetting the edited record then re-importing its
    // file into the same brain must conflict, never resurrect.
    src.call(
        "forget",
        json!({ "ref": edited_ref, "reason": "portability tombstone probe" }),
    )
    .await;
    let cur_after_forget = current_markdown(&src, "porta").await;
    let gone = cur_after_forget
        .iter()
        .find(|r| r.source_ref == stale.source_ref);
    let tomb_ok = matches!(
        brain_core::plan_import_for(&stale, stale_hash.as_deref(), "porta", gone),
        ImportPlan::Conflict { .. }
    );
    per_case.push(PortabilityResult {
        id: "tombstone_conflict".into(),
        passed: tomb_ok && gone.is_none(),
    });

    // Standards parity: an imported fact without evidence lands flagged
    // needs_evidence, exactly like a direct learn (checked via store);
    // strict refuses, and dangling record evidence re-resolution fails
    // at the daemon — pointer-like body text forges nothing.
    let std_brain = current_markdown(&dst, "portb").await;
    let flagged_ok = {
        let name = brain_store::BrainName::parse("portb").unwrap();
        let b = dst.state.brain(&name).await.expect("open portb");
        let rows = b.knowledge.scan_records().await.expect("scan");
        !std_brain.is_empty() && !rows.is_empty() && rows.iter().all(|r| r.needs_evidence)
    };
    // Both probes travel the Markdown path: file text -> parse -> learn.
    let strict_md = "---\ntitle: \"strict import probe\"\nkind: \"fact\"\n---\nstrict probe body\n";
    let (strict_rec, _) = parse_markdown(strict_md).expect("parse strict");
    let strict_refused = braind::tools::dispatch(
        &dst.state,
        SESSION,
        "learn",
        json!({ "title": strict_rec.title, "kind": strict_rec.kind,
                "body": strict_rec.body, "strict": true }),
    )
    .await
    .is_err();
    let dangling_md = "---\ntitle: \"dangling citation probe\"\nkind: \"fact\"\nevidence: [{\"type\":\"record\",\"ref\":\"portb:01ARZ3NDEKTSV4RRFFQ69G5FAV\"}]\n---\nsee portb:01ARZ3NDEKTSV4RRFFQ69G5FAV for proof\n";
    let (dangling_rec, _) = parse_markdown(dangling_md).expect("parse dangling");
    let dangling_refused = braind::tools::dispatch(
        &dst.state,
        SESSION,
        "learn",
        json!({ "title": dangling_rec.title, "kind": dangling_rec.kind,
                "body": dangling_rec.body,
                "evidence": serde_json::to_value(&dangling_rec.evidence).unwrap() }),
    )
    .await
    .is_err();
    per_case.push(PortabilityResult {
        id: "standards_flagged".into(),
        passed: flagged_ok && strict_refused && dangling_refused,
    });

    // Extraction: proposals only; brain stays empty until explicit learn.
    let ext = Daemon::open();
    ext.call(
        "attach",
        json!({ "brains": ["portc"], "create": true, "write": "portc", "description": "extraction fixture" }),
    )
    .await;
    let disabled_ok = matches!(
        extract_candidates(&doc, &ExtractionConfig::default()),
        Err(ExtractionError::Disabled)
    );
    let unavailable_ok = matches!(
        extract_candidates(
            &doc,
            &ExtractionConfig {
                enabled: true,
                ..Default::default()
            }
        ),
        Err(ExtractionError::ModelUnavailable { .. })
    );
    let cfg = ExtractionConfig {
        enabled: true,
        available: true,
        ..Default::default()
    };
    let cands = extract_candidates(&doc, &cfg).expect("extract");
    let hits = expected
        .expected_phrases
        .iter()
        .filter(|p| cands.iter().any(|c| c.body.contains(p.as_str())))
        .count();
    let matched_cands = cands
        .iter()
        .filter(|c| {
            expected
                .expected_phrases
                .iter()
                .any(|p| c.body.contains(p.as_str()))
        })
        .count();
    let precision = if cands.is_empty() {
        0.0
    } else {
        matched_cands as f64 / cands.len() as f64
    };
    let recall = if expected.expected_phrases.is_empty() {
        0.0
    } else {
        hits as f64 / expected.expected_phrases.len() as f64
    };
    let name = brain_store::BrainName::parse("portc").unwrap();
    let b = ext.state.brain(&name).await.expect("open portc");
    let empty_before = b.knowledge.record_count().await.expect("count") == 0;
    // Explicitly learning every candidate (via its learn-args shape,
    // unique titles) persists exactly one record per candidate.
    for c in &cands {
        ext.call("learn", c.to_learn_args()).await;
    }
    let one_after = b.knowledge.record_count().await.expect("count") == cands.len();
    per_case.push(PortabilityResult {
        id: "extraction_golden".into(),
        passed: disabled_ok
            && unavailable_ok
            && empty_before
            && one_after
            && precision >= expected.precision_floor
            && recall >= expected.recall_floor
            && cands.iter().all(|c| c.needs_evidence),
    });

    let passed = per_case.iter().filter(|r| r.passed).count() as f64;
    let total = per_case.len().max(1) as f64;
    PortabilityReport {
        portability: passed / total,
        extraction_precision: precision,
        extraction_recall: recall,
        per_case,
    }
}

// ── public (M12: LongMemEval-ability-mapped publication suite) ────────
//
// Braind-authored synthetic cases (not LoCoMo/LongMemEval data; see
// evals/PUBLISHED.md for the dataset decision and licence note), frozen
// under fixtures/public/. Each case carries its conflict status and the
// turn distance (intervening records learned after the target, before
// the query) so retrieval can be reported separated by both dimensions.
// Each case also has topically similar distractors, learned before the
// target, and passes only when its answer ranks first (a two-part answer:
// in the top two), so a ranking regression changes the outcome.
// Payload tokens are the M1-accounted envelope `cost` sum of the
// answering think page.

#[derive(Deserialize)]
struct Distractor {
    case: String,
    title: String,
    body: String,
}

#[derive(Deserialize)]
struct PublicCase {
    id: String,
    ability: String,
    conflict: String,
    turn_distance: usize,
    title: String,
    body: String,
    #[serde(default)]
    second_title: Option<String>,
    #[serde(default)]
    second_body: Option<String>,
    #[serde(default)]
    update_body: Option<String>,
    query: String,
    marker: String,
    #[serde(default)]
    marker2: Option<String>,
    #[serde(default)]
    old_marker: Option<String>,
    #[serde(default)]
    query_new: Option<String>,
    #[serde(default)]
    new_marker: Option<String>,
    expect: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct PublicResult {
    pub id: String,
    pub ability: String,
    pub conflict: String,
    pub turn_distance: usize,
    pub passed: bool,
    pub payload_tokens: usize,
    /// Whether this case has relevant answers to rank (answer cases).
    /// A rankable case that misses contributes 0 to the metrics below,
    /// never a dropped denominator.
    pub rankable: bool,
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
}

#[derive(Debug, Serialize)]
pub struct SeparationGroup {
    pub key: String,
    pub cases: usize,
    pub accuracy: f64,
    /// Answer-expect cases only; NaN (null in JSON) when a group has none.
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
    pub mean_payload_tokens: f64,
}

#[derive(Debug, Serialize)]
pub struct PublicReport {
    pub accuracy: f64,
    pub mean_payload_tokens: f64,
    pub by_ability: Vec<SeparationGroup>,
    pub by_conflict: Vec<SeparationGroup>,
    pub by_turn_distance: Vec<SeparationGroup>,
    pub per_case: Vec<PublicResult>,
}

/// Per-case binary-relevance metrics over the required markers
/// (1 marker, or 2 for multi-session cases): a missed marker scores 0.
fn case_metrics(page: &Value, markers: &[&str]) -> (f64, f64, f64, f64) {
    let ranks: Vec<Option<usize>> = markers.iter().map(|m| marker_rank(page, m)).collect();
    let frac = |k: usize| {
        ranks.iter().filter(|r| r.is_some_and(|r| r <= k)).count() as f64
            / markers.len().max(1) as f64
    };
    let found: Vec<usize> = ranks.iter().filter_map(|r| *r).collect();
    let mrr = found.iter().min().map(|r| 1.0 / *r as f64).unwrap_or(0.0);
    let dcg: f64 = found
        .iter()
        .filter(|&r| *r <= 10)
        .map(|r| 1.0 / (*r as f64 + 1.0).log2())
        .sum();
    let idcg: f64 = (1..=markers.len())
        .map(|r| 1.0 / (r as f64 + 1.0).log2())
        .sum();
    (
        frac(5),
        frac(10),
        mrr,
        if idcg > 0.0 { dcg / idcg } else { 0.0 },
    )
}

fn separation(groups: Vec<(String, Vec<&PublicResult>)>) -> Vec<SeparationGroup> {
    groups
        .into_iter()
        .map(|(key, rs)| {
            let ranked: Vec<&PublicResult> = rs.iter().filter(|r| r.rankable).copied().collect();
            let metric = |f: &dyn Fn(&PublicResult) -> f64| -> f64 {
                if ranked.is_empty() {
                    f64::NAN
                } else {
                    ranked.iter().map(|r| f(r)).sum::<f64>() / ranked.len() as f64
                }
            };
            SeparationGroup {
                key,
                cases: rs.len(),
                accuracy: rate(rs.iter().map(|r| r.passed)),
                recall_5: metric(&|r| r.recall_5),
                recall_10: metric(&|r| r.recall_10),
                mrr: metric(&|r| r.mrr),
                ndcg_10: metric(&|r| r.ndcg_10),
                mean_payload_tokens: if rs.is_empty() {
                    f64::NAN
                } else {
                    rs.iter().map(|r| r.payload_tokens as f64).sum::<f64>() / rs.len() as f64
                },
            }
        })
        .collect()
}

fn grouped(cases: &[PublicResult], key: &dyn Fn(&PublicResult) -> String) -> Vec<SeparationGroup> {
    let mut keys: Vec<String> = Vec::new();
    for c in cases {
        let k = key(c);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys.sort();
    separation(
        keys.into_iter()
            .map(|k| {
                let rs: Vec<&PublicResult> = cases.iter().filter(|c| key(c) == k).collect();
                (k, rs)
            })
            .collect(),
    )
}

fn page_cost(page: &Value) -> usize {
    page["results"]
        .as_array()
        .map(|rs| {
            rs.iter()
                .map(|e| e["cost"].as_u64().unwrap_or(0) as usize)
                .sum()
        })
        .unwrap_or(0)
}

fn marker_rank(page: &Value, marker: &str) -> Option<usize> {
    page["results"].as_array().and_then(|rs| {
        rs.iter()
            .position(|e| e["excerpt"].as_str().unwrap_or("").contains(marker))
            .map(|i| i + 1)
    })
}

/// The pass mark for ranking: every required marker within the top
/// `markers.len()` results — rank 1 for a single answer, the top two for a
/// pair.
fn ranks_first(page: &Value, markers: &[&str]) -> bool {
    markers
        .iter()
        .all(|m| marker_rank(page, m).is_some_and(|r| r <= markers.len()))
}

pub async fn public(fixtures: &Path) -> PublicReport {
    let embedder = Arc::new(HashEmbedder::new(64));
    public_with(fixtures, embedder.clone(), embedder).await
}

/// The public suite over the given ranking models.
async fn public_with(
    fixtures: &Path,
    embedder: Arc<dyn Embedder>,
    encoder: Arc<dyn LateInteractionEncoder>,
) -> PublicReport {
    let cases: Vec<PublicCase> = read_jsonl(&fixtures.join("public/cases.jsonl"));
    let distractors: Vec<Distractor> = read_jsonl(&fixtures.join("public/distractors.jsonl"));
    let mut per_case: Vec<PublicResult> = Vec::new();
    for c in &cases {
        let _env = AbstentionEnv::on();
        let d = Daemon::open_with(embedder.clone(), encoder.clone());
        d.call(
            "attach",
            json!({ "brains": ["public"], "create": true, "write": "public", "description": "public eval fixture" }),
        )
        .await;
        for other in distractors.iter().filter(|x| x.case == c.id) {
            d.call(
                "learn",
                json!({ "title": other.title, "kind": "fact", "body": other.body }),
            )
            .await;
        }
        let learned = d
            .call(
                "learn",
                json!({ "title": c.title, "kind": "fact", "body": c.body }),
            )
            .await;
        let r#ref = learned["ref"].as_str().unwrap().to_string();
        if let (Some(t), Some(b)) = (&c.second_title, &c.second_body) {
            d.call("learn", json!({ "title": t, "kind": "fact", "body": b }))
                .await;
        }
        // Turn distance by construction: exactly this many intervening
        // records are learned after the target and before the query
        // (and before any update, so an as-of instant after them still
        // sees them as distractors).
        for i in 0..c.turn_distance {
            d.call(
                "learn",
                json!({ "title": format!("intervening note {} {}", c.id, i), "kind": "fact",
                        "body": format!("intervening routine checklist entry {} for {}", i, c.id) }),
            )
            .await;
        }
        let after_v1 = chrono::Utc::now().to_rfc3339();
        if let Some(new_body) = &c.update_body {
            d.call(
                "relearn",
                json!({ "ref": r#ref, "reason": "public fixture update", "changes": { "body": new_body } }),
            )
            .await;
        }
        if c.expect == "abstention_tombstoned_only" {
            d.call(
                "forget",
                json!({ "ref": r#ref, "reason": "public fixture retire" }),
            )
            .await;
        }
        let page = d.call("think", json!({ "query": c.query, "n": 10 })).await;
        let mut payload = page_cost(&page);
        let mut markers: Vec<&str> = vec![&c.marker];
        if let Some(m2) = &c.marker2 {
            markers.push(m2);
        }
        let (r5, r10, mrr_v, ndcg_v) = case_metrics(&page, &markers);
        let passed = match c.expect.as_str() {
            "answer" => {
                // Every required marker ranked first, no stale text, and no
                // false-positive abstention on a live answer.
                ranks_first(&page, &markers)
                    && page.get("abstention").is_none()
                    && c.old_marker
                        .as_deref()
                        .is_none_or(|old| !excerpt_has(&page, old))
            }
            "temporal_old" => {
                let old = d
                    .call(
                        "think",
                        json!({ "query": c.query, "n": 10, "as_of": after_v1 }),
                    )
                    .await;
                payload += page_cost(&old);
                let current = d
                    .call(
                        "think",
                        json!({ "query": c.query_new.clone().unwrap_or_default(), "n": 10 }),
                    )
                    .await;
                payload += page_cost(&current);
                // The initial current-time page (billed above) must not
                // leak the old text; the as-of page must echo its instant
                // and rank the old marker first, labelled stale; the current
                // query must rank the new marker first.
                !excerpt_has(&page, &c.marker)
                    && old["as_of"].is_string()
                    && ranks_first(&old, &[&c.marker])
                    && old["results"].as_array().is_some_and(|rs| {
                        rs.iter().any(|e| {
                            e["excerpt"].as_str().unwrap_or("").contains(&c.marker)
                                && e["stale"] == true
                        })
                    })
                    && c.new_marker
                        .as_deref()
                        .is_some_and(|m| ranks_first(&current, &[m]))
            }
            "abstention_tombstoned_only" | "abstention_shadowed_only" => {
                let want = c.expect.trim_start_matches("abstention_");
                !excerpt_has(&page, &c.marker)
                    && page["abstention"]["reason"] == want
                    && page["abstention"]["refs"]
                        .as_array()
                        .is_some_and(|refs| refs.iter().any(|r| r.as_str() == Some(r#ref.as_str())))
            }
            other => panic!("{}: unknown expect {other:?}", c.id),
        };
        let rankable = c.expect == "answer";
        per_case.push(PublicResult {
            id: c.id.clone(),
            ability: c.ability.clone(),
            conflict: c.conflict.clone(),
            turn_distance: c.turn_distance,
            passed,
            payload_tokens: payload,
            // Abstention/temporal have no single relevant answer to
            // rank; answer cases always contribute, hit or miss.
            rankable,
            recall_5: if rankable { r5 } else { 0.0 },
            recall_10: if rankable { r10 } else { 0.0 },
            mrr: if rankable { mrr_v } else { 0.0 },
            ndcg_10: if rankable { ndcg_v } else { 0.0 },
        });
    }
    let accuracy = rate(per_case.iter().map(|r| r.passed));
    let mean_payload_tokens = if per_case.is_empty() {
        f64::NAN
    } else {
        per_case
            .iter()
            .map(|r| r.payload_tokens as f64)
            .sum::<f64>()
            / per_case.len() as f64
    };
    PublicReport {
        accuracy,
        mean_payload_tokens,
        by_ability: grouped(&per_case, &|r| r.ability.clone()),
        by_conflict: grouped(&per_case, &|r| r.conflict.clone()),
        by_turn_distance: grouped(&per_case, &|r| match r.turn_distance {
            0 => "0".to_string(),
            1 | 2 => "1-2".to_string(),
            _ => "3+".to_string(),
        }),
        per_case,
    }
}

#[cfg(test)]
mod public_tests {
    use super::*;

    fn case(
        id: &str,
        conflict: &str,
        dist: usize,
        rank: Option<usize>,
        passed: bool,
    ) -> PublicResult {
        // Build through the real per-case metric path: a page whose
        // excerpts place the marker at `rank` (or nowhere).
        let results: Vec<Value> = (1..=12usize)
            .map(|i| {
                json!({ "excerpt": if Some(i) == rank { "hit marker here" } else { "other text" }, "cost": 1 })
            })
            .collect();
        let page = json!({ "results": results });
        let (r5, r10, mrr, ndcg) = case_metrics(&page, &["marker"]);
        PublicResult {
            id: id.into(),
            ability: "extraction".into(),
            conflict: conflict.into(),
            turn_distance: dist,
            passed,
            payload_tokens: 100,
            rankable: rank.is_some() || conflict != "tombstoned",
            recall_5: r5,
            recall_10: r10,
            mrr,
            ndcg_10: ndcg,
        }
    }

    #[test]
    fn separation_groups_metrics_and_empty_rank_groups() {
        let cases = vec![
            case("a", "current", 0, Some(1), true),
            case("b", "current", 5, Some(4), true),
            case("c", "tombstoned", 2, None, true),
        ];
        // The tombstoned case is non-rankable by construction above.
        let cases: Vec<PublicResult> = cases
            .into_iter()
            .map(|mut c| {
                if c.id == "c" {
                    c.rankable = false;
                }
                c
            })
            .collect();
        let by_conflict = grouped(&cases, &|r| r.conflict.clone());
        let current = by_conflict.iter().find(|g| g.key == "current").unwrap();
        assert_eq!(current.cases, 2);
        assert_eq!(current.accuracy, 1.0);
        assert_eq!(current.recall_5, 1.0);
        assert!((current.mrr - 0.625).abs() < 1e-9);
        let tomb = by_conflict.iter().find(|g| g.key == "tombstoned").unwrap();
        assert!(tomb.recall_5.is_nan() && tomb.mrr.is_nan());
        assert_eq!(tomb.accuracy, 1.0);
        let by_dist = grouped(&cases, &|r| match r.turn_distance {
            0 => "0".to_string(),
            1 | 2 => "1-2".to_string(),
            _ => "3+".to_string(),
        });
        assert_eq!(by_dist.len(), 3);
    }

    #[test]
    fn separation_missed_rankable_cases_score_zero_not_dropped() {
        // One hit + two complete misses: metrics are over all 3.
        let cases = vec![
            case("a", "current", 0, Some(1), true),
            case("b", "current", 0, None, false),
            case("c", "current", 0, None, false),
        ];
        let g = grouped(&cases, &|r| r.conflict.clone());
        assert!((g[0].recall_5 - 1.0 / 3.0).abs() < 1e-9);
        assert!((g[0].recall_10 - 1.0 / 3.0).abs() < 1e-9);
        assert!((g[0].mrr - 1.0 / 3.0).abs() < 1e-9);
        // All-miss group reports 0, not NaN.
        let misses = vec![case("x", "current", 0, None, false)];
        let g = grouped(&misses, &|r| r.conflict.clone());
        assert_eq!(g[0].recall_5, 0.0);
        assert_eq!(g[0].ndcg_10, 0.0);
        // Rank 6 counts for R@10 only; rank 11 for neither.
        let late = vec![
            case("y", "current", 0, Some(6), false),
            case("z", "current", 0, Some(11), false),
        ];
        let g = grouped(&late, &|r| r.conflict.clone());
        assert_eq!(g[0].recall_5, 0.0);
        assert_eq!(g[0].recall_10, 0.5);
    }

    #[test]
    fn case_metrics_two_marker_multi_session() {
        let page = json!({ "results": [
            { "excerpt": "first marker", "cost": 1 },
            { "excerpt": "filler", "cost": 1 },
            { "excerpt": "second marker", "cost": 1 }
        ]});
        let (r5, r10, mrr, ndcg) = case_metrics(&page, &["first", "second"]);
        assert_eq!((r5, r10), (1.0, 1.0));
        assert_eq!(mrr, 1.0);
        assert!(ndcg < 1.0 && ndcg > 0.8);
        let (r5, _, _, _) = case_metrics(&page, &["first", "absent"]);
        assert_eq!(r5, 0.5);
    }

    /// Embeds every text identically, so a ranking carries no signal and
    /// orders records by when they were written.
    struct Blind(HashEmbedder);

    impl Blind {
        const TEXT: &'static str = "blind";
    }

    #[async_trait::async_trait]
    impl Embedder for Blind {
        fn id(&self) -> &brain_embed::ModelId {
            Embedder::id(&self.0)
        }
        fn dim(&self) -> usize {
            self.0.dim()
        }
        async fn embed_docs(&self, texts: &[String]) -> brain_embed::Result<Vec<Vec<f32>>> {
            self.0
                .embed_docs(&vec![Self::TEXT.to_string(); texts.len()])
                .await
        }
        async fn embed_query(&self, _text: &str) -> brain_embed::Result<Vec<f32>> {
            self.0.embed_query(Self::TEXT).await
        }
    }

    #[async_trait::async_trait]
    impl LateInteractionEncoder for Blind {
        fn id(&self) -> &brain_embed::ModelId {
            Embedder::id(&self.0)
        }
        async fn encode_doc(&self, _text: &str) -> brain_embed::Result<brain_embed::TokenMatrix> {
            self.0.encode_doc(Self::TEXT).await
        }
        async fn encode_query(&self, _text: &str) -> brain_embed::Result<brain_embed::TokenMatrix> {
            self.0.encode_query(Self::TEXT).await
        }
    }

    #[tokio::test]
    async fn a_ranker_with_no_signal_fails_every_ranked_case() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let blind = Arc::new(Blind(HashEmbedder::new(64)));
        let report = public_with(&fixtures, blind.clone(), blind).await;
        let survivors: Vec<&str> = report
            .per_case
            .iter()
            .filter(|r| r.passed && (r.rankable || r.ability == "temporal"))
            .map(|r| r.id.as_str())
            .collect();
        assert!(
            survivors.is_empty(),
            "passed without ranking signal: {survivors:?}"
        );
    }

    #[test]
    fn rank_pass_mark_is_first_place_or_the_top_two() {
        let page = json!({ "results": [
            { "excerpt": "other" },
            { "excerpt": "first marker" },
            { "excerpt": "second marker" }
        ]});
        assert!(!ranks_first(&page, &["first"]), "rank 2 is not first");
        assert!(
            !ranks_first(&page, &["first", "second"]),
            "rank 3 is outside the top two"
        );
        let page = json!({ "results": [
            { "excerpt": "second marker" },
            { "excerpt": "first marker" }
        ]});
        assert!(ranks_first(&page, &["first", "second"]));
        assert!(ranks_first(&page, &["second"]));
    }

    #[test]
    fn every_case_has_twenty_distractors_without_its_markers() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/public");
        let cases: Vec<PublicCase> = read_jsonl(&fixtures.join("cases.jsonl"));
        let distractors: Vec<Distractor> = read_jsonl(&fixtures.join("distractors.jsonl"));
        for c in &cases {
            let own: Vec<&Distractor> = distractors.iter().filter(|d| d.case == c.id).collect();
            assert!(own.len() >= 20, "{}: {} distractors", c.id, own.len());
            let markers = [
                Some(&c.marker),
                c.marker2.as_ref(),
                c.old_marker.as_ref(),
                c.new_marker.as_ref(),
            ];
            for marker in markers.into_iter().flatten() {
                assert!(
                    own.iter().all(|d| !d.body.contains(marker.as_str())),
                    "{}: a distractor carries {marker:?}",
                    c.id
                );
            }
        }
    }

    #[test]
    fn separation_empty_input_yields_no_groups() {
        assert!(grouped(&[], &|r: &PublicResult| r.conflict.clone()).is_empty());
    }
}
