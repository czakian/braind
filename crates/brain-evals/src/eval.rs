//! Per-query eval runner: think vs think_degraded, metric computation (§2.10).

use std::collections::{HashMap, HashSet};

use brain_embed::retrieval::{think, think_degraded, Index, ThinkArgs};
use brain_embed::{Embedder, LateInteractionEncoder};
use serde::Serialize;

use crate::metrics::{mrr, ndcg_at_k, recall_at_k};

#[derive(Debug, Serialize)]
pub struct QueryResult {
    pub id: String,
    pub query: String,
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
    pub deg_recall_5: f64,
    pub deg_recall_10: f64,
    pub deg_mrr: f64,
    pub deg_ndcg_10: f64,
}

#[derive(Debug, Serialize)]
pub struct AggMetrics {
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
}

pub fn agg(results: &[QueryResult]) -> (AggMetrics, AggMetrics) {
    let n = results.len() as f64;
    let hash = AggMetrics {
        recall_5: results.iter().map(|r| r.recall_5).sum::<f64>() / n,
        recall_10: results.iter().map(|r| r.recall_10).sum::<f64>() / n,
        mrr: results.iter().map(|r| r.mrr).sum::<f64>() / n,
        ndcg_10: results.iter().map(|r| r.ndcg_10).sum::<f64>() / n,
    };
    let degraded = AggMetrics {
        recall_5: results.iter().map(|r| r.deg_recall_5).sum::<f64>() / n,
        recall_10: results.iter().map(|r| r.deg_recall_10).sum::<f64>() / n,
        mrr: results.iter().map(|r| r.deg_mrr).sum::<f64>() / n,
        ndcg_10: results.iter().map(|r| r.deg_ndcg_10).sum::<f64>() / n,
    };
    (hash, degraded)
}

/// Relevant entry from queries.jsonl.
#[derive(Debug, serde::Deserialize)]
pub struct RelevantEntry {
    pub doc: String,
    pub grade: u8,
}

/// One query from queries.jsonl.
#[derive(Debug, serde::Deserialize)]
pub struct QuerySpec {
    pub id: String,
    pub query: String,
    pub relevant: Vec<RelevantEntry>,
}

/// Map envelope titles back to stems via the stem→title map.
fn titles_to_stems<'a>(
    titles: &'a [String],
    title_to_stem: &'a HashMap<String, String>,
) -> Vec<&'a str> {
    titles
        .iter()
        .filter_map(|t| title_to_stem.get(t).map(|s| s.as_str()))
        .collect()
}

pub async fn run_query(
    index: &Index,
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    spec: &QuerySpec,
    title_to_stem: &HashMap<String, String>,
) -> QueryResult {
    let args = ThinkArgs {
        query: spec.query.clone(),
        n: Some(10),
        ..Default::default()
    };

    // Grade map for nDCG.
    let grades_owned: HashMap<String, u8> = spec
        .relevant
        .iter()
        .map(|r| (r.doc.clone(), r.grade))
        .collect();
    let grades: HashMap<&str, u8> =
        grades_owned.iter().map(|(k, &v)| (k.as_str(), v)).collect();
    let relevant_stems: HashSet<&str> = grades_owned.keys().map(|s| s.as_str()).collect();

    // Hash embedder path.
    let hash_titles: Vec<String> = match think(index, embedder, encoder, &args).await {
        Ok(resp) => resp.results.into_iter().map(|e| e.title).collect(),
        Err(_) => vec![],
    };
    let hash_stems = titles_to_stems(&hash_titles, title_to_stem);

    // Degraded (token-overlap) path.
    let deg_titles: Vec<String> = think_degraded(index, &args)
        .results
        .into_iter()
        .map(|e| e.title)
        .collect();
    let deg_stems = titles_to_stems(&deg_titles, title_to_stem);

    QueryResult {
        id: spec.id.clone(),
        query: spec.query.clone(),
        recall_5: recall_at_k(&hash_stems, &relevant_stems, 5),
        recall_10: recall_at_k(&hash_stems, &relevant_stems, 10),
        mrr: mrr(&hash_stems, &relevant_stems),
        ndcg_10: ndcg_at_k(&hash_stems, &grades, 10),
        deg_recall_5: recall_at_k(&deg_stems, &relevant_stems, 5),
        deg_recall_10: recall_at_k(&deg_stems, &relevant_stems, 10),
        deg_mrr: mrr(&deg_stems, &relevant_stems),
        deg_ndcg_10: ndcg_at_k(&deg_stems, &grades, 10),
    }
}
