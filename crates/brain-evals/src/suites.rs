//! The two daemon-level eval suites (DESIGN-v1 §11, P5): **navigation** —
//! a detail question must land in the right chapter via snippet → context
//! → summary — and **routing** — mixed questions must each be answered from
//! the right plane. Both run the real daemon in-process through its wire
//! verbs (`tools::dispatch`), so they measure exactly what an agent gets:
//! citation resolution, projections, generated descriptors and all.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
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
        let home = tempfile::tempdir().expect("tempdir");
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = Config::default();
        config.origin.user = Some("evals".into());
        config.origin.host = Some("local".into());
        let state = AppState::open(
            BraindHome::new(home.path()),
            config,
            embedder.clone(),
            embedder,
        )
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
