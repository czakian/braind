//! brain-evals: scored retrieval eval harness (PLAN 2.10).
//!
//! Run from workspace root: `cargo run -p brain-evals [-- --gate <f64>]`

mod corpus;
mod eval;
mod metrics;
mod suites;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use brain_embed::codec::colbert_to_f16_bytes;
use brain_embed::hash_embed::HashEmbedder;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::AttachedBrain;
use serde::Serialize;

use crate::eval::{agg, run_query, AggMetrics, QueryResult, QuerySpec};

#[derive(Serialize)]
struct Output {
    timestamp: String,
    aggregate: AggOutput,
    per_query: Vec<QueryResult>,
    navigation: suites::NavReport,
    routing: suites::RouteReport,
}

#[derive(Serialize)]
struct AggOutput {
    hash: AggMetrics,
}

/// Walk up from cwd to find the workspace root (contains skills/ and evals/).
fn find_root() -> PathBuf {
    let mut dir = std::env::current_dir().expect("cwd");
    loop {
        if dir.join("skills").is_dir() && dir.join("evals").is_dir() {
            return dir;
        }
        if !dir.pop() {
            break;
        }
    }
    std::env::current_dir().expect("cwd")
}

fn load_queries(path: &Path) -> Vec<QuerySpec> {
    let src = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    src.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad query line: {e}\n{l}")))
        .collect()
}

fn print_table(results: &[QueryResult], agg: &AggMetrics) {
    println!(
        "\n{:<8} {:>8} {:>8} {:>8} {:>8}",
        "id", "R@5", "R@10", "MRR", "nDCG@10"
    );
    println!("{}", "-".repeat(46));
    for r in results {
        println!(
            "{:<8} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
            r.id, r.recall_5, r.recall_10, r.mrr, r.ndcg_10,
        );
    }
    println!("{}", "-".repeat(46));
    println!(
        "{:<8} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
        "AGGREGATE", agg.recall_5, agg.recall_10, agg.mrr, agg.ndcg_10,
    );
    println!();
}

#[tokio::main]
async fn main() {
    // Parse --gate / --nav-gate / --route-gate <f64> and --fixtures.
    let mut gate: Option<f64> = None;
    let mut nav_gate: Option<f64> = None;
    let mut route_gate: Option<f64> = None;
    let mut fixtures = false;
    let mut args_iter = std::env::args().skip(1);
    // A malformed or missing gate value must not silently disable the
    // gate — that would pass CI on a typo.
    let floor = |flag: &str, what: &str, it: &mut std::iter::Skip<std::env::Args>| -> f64 {
        let v = it.next().unwrap_or_else(|| {
            eprintln!("brain-evals: {flag} requires a value ({what})");
            std::process::exit(2);
        });
        v.parse().unwrap_or_else(|_| {
            eprintln!("brain-evals: invalid {flag} value {v:?} (expected a float)");
            std::process::exit(2);
        })
    };
    while let Some(arg) = args_iter.next() {
        match arg.as_str() {
            "--gate" => gate = Some(floor("--gate", "nDCG@10 floor", &mut args_iter)),
            "--nav-gate" => {
                nav_gate = Some(floor("--nav-gate", "navigated-rate floor", &mut args_iter))
            }
            "--route-gate" => {
                route_gate = Some(floor("--route-gate", "routed-rate floor", &mut args_iter))
            }
            // Load the frozen snapshot under crates/brain-evals/fixtures instead
            // of the live corpus, so the retrieval-code gate is stable across
            // prompt edits (§1f).
            "--fixtures" => fixtures = true,
            // The v0 in-memory index and its --lance switch are gone: the
            // partition store is the only retrieval path (matched v0 to
            // four decimals before the switch; that number is the floor).
            "--lance" => {}
            _ => {}
        }
    }

    let root = find_root();
    println!("workspace root: {}", root.display());

    // The corpus + queries come from the frozen fixtures when --fixtures is set;
    // results still write under the live evals/results (gitignored).
    let corpus_root = if fixtures {
        root.join("crates/brain-evals/fixtures")
    } else {
        root.clone()
    };
    if fixtures {
        println!("using frozen fixture corpus: {}", corpus_root.display());
    }

    let (entries, stem_title_map) = corpus::load_corpus(&corpus_root);
    println!("loaded {} corpus documents", entries.len());

    // Invert: title → stem for envelope matching.
    let title_to_stem: HashMap<String, String> = stem_title_map
        .iter()
        .map(|(stem, title)| (title.clone(), stem.clone()))
        .collect();

    let embedder = HashEmbedder::new(64);

    let queries_path = corpus_root.join("evals/queries.jsonl");
    let queries = load_queries(&queries_path);
    if queries.is_empty() {
        // agg() would divide by zero and report NaN aggregates.
        eprintln!(
            "brain-evals: no queries in {} — nothing to evaluate",
            queries_path.display()
        );
        std::process::exit(1);
    }

    let mut results = Vec::with_capacity(queries.len());
    // Publish the corpus into a temp partition — the daemon's write path —
    // then run the query set through the daemon's think.
    let tmp = tempfile::tempdir().expect("tempdir");
    let (partition, knowledge) = build_partition(tmp.path(), entries, &embedder).await;
    println!(
        "partition built: {} records",
        knowledge.record_count().await.expect("count")
    );
    let stores = [AttachedBrain {
        brain: brain_store::BrainName::parse("eval").unwrap(),
        canonical: brain_store::BrainName::parse("eval").unwrap(),
        partition: &partition,
        knowledge: &knowledge,
        window_floor: None,
    }];
    println!("running {} queries…\n", queries.len());
    for spec in &queries {
        let r = run_query(&stores, &embedder, &embedder, spec, &title_to_stem).await;
        results.push(r);
    }

    let hash_agg = agg(&results);
    print_table(&results, &hash_agg);

    // The daemon-level suites always run on their frozen fixtures: they
    // gate behaviour (navigation, routing), not the live prompt corpus.
    let suite_fixtures = root.join("crates/brain-evals/fixtures");
    let navigation = suites::navigation(&suite_fixtures).await;
    println!("navigation (snippet → context → summary):");
    for r in &navigation.per_query {
        println!(
            "  {:<5} snippet {:<5} context {:<5} summary {:<5}",
            r.id, r.snippet, r.context, r.summary
        );
    }
    println!(
        "  snippet {:.3}  context {:.3}  summary {:.3}  navigated {:.3}\n",
        navigation.snippet, navigation.context, navigation.summary, navigation.navigated
    );
    let routing = suites::routing(&suite_fixtures).await;
    println!("routing (right plane at rank 1, answer in the top 3):");
    for r in &routing.per_query {
        println!(
            "  {:<5} plane {:<5} answer {:<5} {}",
            r.id,
            r.plane,
            r.answer,
            r.top.join(" | ")
        );
    }
    println!(
        "  plane {:.3}  answer {:.3}  routed {:.3}\n",
        routing.plane, routing.answer, routing.routed
    );

    // Write evals/results/latest.json.
    let out_dir = root.join("evals/results");
    std::fs::create_dir_all(&out_dir).expect("create evals/results");
    let out = Output {
        timestamp: chrono::Utc::now().to_rfc3339(),
        aggregate: AggOutput { hash: hash_agg },
        per_query: results,
        navigation,
        routing,
    };
    let json = serde_json::to_string_pretty(&out).expect("serialize");
    std::fs::write(out_dir.join("latest.json"), &json).expect("write latest.json");
    println!("results written to evals/results/latest.json");

    if let Some(floor) = gate {
        let ndcg = out.aggregate.hash.ndcg_10;
        // A plain `<` is false for NaN; NaN must fail the gate.
        if ndcg.is_nan() || ndcg < floor {
            eprintln!("GATE FAILED: nDCG@10 {ndcg:.4} < {floor:.4}");
            std::process::exit(1);
        }
        println!("gate passed: nDCG@10 {ndcg:.4} >= {floor:.4}");
    }
    let mut failed = false;
    for (name, value, floor) in [
        ("navigated", out.navigation.navigated, nav_gate),
        ("routed", out.routing.routed, route_gate),
    ] {
        let Some(floor) = floor else { continue };
        // NaN (an empty suite) must fail, so test the passing side.
        if value >= floor {
            println!("gate passed: {name} {value:.4} >= {floor:.4}");
        } else {
            eprintln!("GATE FAILED: {name} {value:.4} < {floor:.4}");
            failed = true;
        }
    }
    if failed {
        std::process::exit(1);
    }
}

/// Publish the eval corpus into a fresh v1 partition, replicating the write
/// path a daemon `learn` performs: chunk, embed (hash), f16-encode, publish.
async fn build_partition(
    dir: &std::path::Path,
    entries: Vec<corpus::CorpusEntry>,
    embedder: &HashEmbedder,
) -> (brain_store::Partition, brain_store::Knowledge) {
    use brain_core::chunk::{chunk, est_tokens, Chunk, ContentType, DEFAULT_MAX_TOKENS};
    use brain_core::record::Kind;
    use brain_store::knowledge::now_ts;
    use brain_store::{BrainName, ChunkRow, HostOrigin, Knowledge, Manifest, Partition, RecordRow};

    let manifest = Manifest {
        brain: BrainName::parse("eval").unwrap(),
        description: "eval corpus".into(),
        origin: HostOrigin::new("evals", "local").unwrap(),
        model: "hash-64".into(),
        model_revision: "r0".into(),
        model_dim: embedder.dim(),
        pinned: false,
        default_window_days: None,
        created_at: chrono::Utc::now(),
    };
    let partition = Partition::create(&dir.join("eval"), &manifest).expect("create partition");
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), embedder.dim())
        .await
        .expect("open knowledge");

    for entry in entries {
        let r = entry.record;
        let pieces: Vec<Chunk> =
            if r.kind == Kind::Source || est_tokens(&r.body) > DEFAULT_MAX_TOKENS {
                chunk(&r.body, ContentType::Markdown, DEFAULT_MAX_TOKENS)
            } else {
                vec![Chunk {
                    index: 0,
                    breadcrumb: String::new(),
                    text: r.body.clone(),
                }]
            };
        let texts: Vec<String> = pieces
            .iter()
            .map(|c| brain_embed::embed_text(&r.title, &c.text))
            .collect();
        let dense = embedder.embed_docs(&texts).await.expect("embed");
        let mats = embedder.encode_docs(&texts).await.expect("encode");

        let entity_id = r.id.to_string();
        let version_id = ulid::Ulid::new().to_string();
        let kind = serde_json::to_value(r.kind)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        let tier = serde_json::to_value(r.tier)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        let record_row = RecordRow {
            entity_id: entity_id.clone(),
            version_id: version_id.clone(),
            rev: 0,
            created_at: now_ts(),
            kind: kind.clone(),
            tier: tier.clone(),
            title: r.title.clone(),
            body: r.body.clone(),
            topics: r.topics.clone(),
            tags: r.tags.clone(),
            confidence: r.confidence,
            needs_evidence: r.needs_evidence,
            evidence: serde_json::to_string(&r.evidence).unwrap(),
            links: r
                .links
                .iter()
                .map(|l| {
                    (
                        serde_json::to_value(l.rel)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_string(),
                        l.to.to_string(),
                    )
                })
                .collect(),
            origin: serde_json::to_string(&r.origin).unwrap(),
            tombstone: false,
            reason: None,
            query: None,
        };
        let chunks: Vec<ChunkRow> = pieces
            .into_iter()
            .zip(dense)
            .zip(mats)
            .map(|((c, d), m)| ChunkRow {
                version_id: version_id.clone(),
                entity_id: entity_id.clone(),
                chunk_index: c.index as i32,
                breadcrumb: c.breadcrumb,
                text: c.text,
                dense: Some(d),
                colbert: Some(colbert_to_f16_bytes(&m)),
                colbert_tokens: m.tokens() as i32,
                created_at: now_ts(),
                tier: tier.clone(),
                kind: kind.clone(),
                topics: vec![],
                tags: vec![],
                confidence: r.confidence,
            })
            .collect();
        brain_store::publish(&partition, &knowledge, record_row, chunks)
            .await
            .expect("publish");
    }
    (partition, knowledge)
}
