//! brain-evals: scored retrieval eval harness (PLAN 2.10).
//!
//! Run from workspace root: `cargo run -p brain-evals [-- --gate <f64>]`

mod corpus;
mod eval;
mod metrics;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use brain_embed::hash_embed::HashEmbedder;
use brain_embed::retrieval::Index;
use serde::Serialize;

use crate::eval::{agg, run_query, AggMetrics, QueryResult, QuerySpec};

#[derive(Serialize)]
struct Output {
    timestamp: String,
    aggregate: AggOutput,
    per_query: Vec<QueryResult>,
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
    // Parse --gate <f64> and --fixtures.
    let mut gate: Option<f64> = None;
    let mut fixtures = false;
    let mut args_iter = std::env::args().skip(1);
    while let Some(arg) = args_iter.next() {
        match arg.as_str() {
            // A malformed or missing gate value must not silently disable the
            // gate — that would pass CI on a typo.
            "--gate" => {
                let v = args_iter.next().unwrap_or_else(|| {
                    eprintln!("brain-evals: --gate requires a value (nDCG@10 floor)");
                    std::process::exit(2);
                });
                gate = Some(v.parse().unwrap_or_else(|_| {
                    eprintln!("brain-evals: invalid --gate value {v:?} (expected a float)");
                    std::process::exit(2);
                }));
            }
            // Load the frozen snapshot under crates/brain-evals/fixtures instead
            // of the live corpus, so the retrieval-code gate is stable across
            // prompt edits (§1f).
            "--fixtures" => fixtures = true,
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
    let records = entries.into_iter().map(|e| ("eval".to_string(), e.record));
    let index = Index::build(records, Some(&embedder), Some(&embedder))
        .await
        .expect("index build");
    println!("index built: {} chunks", index.chunks.len());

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
    println!("running {} queries…\n", queries.len());

    let mut results = Vec::with_capacity(queries.len());
    for spec in &queries {
        let r = run_query(&index, &embedder, &embedder, spec, &title_to_stem).await;
        results.push(r);
    }

    let hash_agg = agg(&results);
    print_table(&results, &hash_agg);

    // Write evals/results/latest.json.
    let out_dir = root.join("evals/results");
    std::fs::create_dir_all(&out_dir).expect("create evals/results");
    let out = Output {
        timestamp: chrono::Utc::now().to_rfc3339(),
        aggregate: AggOutput { hash: hash_agg },
        per_query: results,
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
}
