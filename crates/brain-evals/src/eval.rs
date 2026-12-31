//! Per-query eval runner: think + metric computation (§2.10).

use std::collections::{HashMap, HashSet};

use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::{think, AttachedBrain, AttachedViews, ThinkArgs};
use serde::Serialize;

use crate::metrics::{mrr, ndcg_at_k, recall_at_k};

/// The page size every ranking metric is computed over.
const PAGE_N: usize = 10;

/// Page budget of the ranking metrics: far above what [`PAGE_N`] results
/// can cost, so a relevant document is missed because of its rank and
/// never because the page ran out of tokens.
const RANKING_BUDGET: usize = 1_000_000;

#[derive(Debug, Clone, Serialize)]
pub struct QueryResult {
    pub id: String,
    pub query: String,
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
    /// Results on the scored page.
    pub returned: usize,
    /// More matched than the page holds. With fewer than ten results
    /// returned, the page budget or the candidate pool cut it.
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct AggMetrics {
    pub recall_5: f64,
    pub recall_10: f64,
    pub mrr: f64,
    pub ndcg_10: f64,
}

pub fn agg(results: &[QueryResult]) -> AggMetrics {
    let n = results.len() as f64;
    AggMetrics {
        recall_5: results.iter().map(|r| r.recall_5).sum::<f64>() / n,
        recall_10: results.iter().map(|r| r.recall_10).sum::<f64>() / n,
        mrr: results.iter().map(|r| r.mrr).sum::<f64>() / n,
        ndcg_10: results.iter().map(|r| r.ndcg_10).sum::<f64>() / n,
    }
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
        .map(|t| {
            // An unmapped title stays in the ranked list as a never-relevant
            // placeholder — dropping it would compress the ranks below it.
            title_to_stem.get(t).map_or(t.as_str(), |s| s.as_str())
        })
        .collect()
}

/// Run one graded query through the daemon's think over the eval
/// partition and score the ranked titles at depth k.
pub async fn run_query_sparse(
    stores: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    spec: &QuerySpec,
    title_to_stem: &HashMap<String, String>,
    sparse: bool,
) -> QueryResult {
    run_query_cfg(
        stores,
        embedder,
        encoder,
        spec,
        title_to_stem,
        sparse,
        brain_search::BlendConfig::shipped(sparse, embedder.id()),
    )
    .await
}

/// M7: same as `run_query_sparse` with an explicit blend/pool config.
#[allow(clippy::too_many_arguments)]
pub async fn run_query_cfg(
    stores: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    spec: &QuerySpec,
    title_to_stem: &HashMap<String, String>,
    sparse: bool,
    blend: brain_search::BlendConfig,
) -> QueryResult {
    let args = ThinkArgs {
        query: spec.query.clone(),
        n: Some(PAGE_N),
        budget_tokens: Some(RANKING_BUDGET),
        sparse,
        blend: Some(blend),
        ..Default::default()
    };
    score_page(stores, embedder, encoder, spec, title_to_stem, &args).await
}

/// The agent view: the same query asking for ten results and naming no
/// budget, scored on the page the default budget leaves.
pub async fn run_query_agent_view(
    stores: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    spec: &QuerySpec,
    title_to_stem: &HashMap<String, String>,
    sparse: bool,
) -> QueryResult {
    let args = ThinkArgs {
        query: spec.query.clone(),
        n: Some(PAGE_N),
        sparse,
        blend: Some(brain_search::BlendConfig::shipped(sparse, embedder.id())),
        ..Default::default()
    };
    score_page(stores, embedder, encoder, spec, title_to_stem, &args).await
}

async fn score_page(
    stores: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    spec: &QuerySpec,
    title_to_stem: &HashMap<String, String>,
    args: &ThinkArgs,
) -> QueryResult {
    let grades_owned: HashMap<String, u8> = spec
        .relevant
        .iter()
        .map(|r| (r.doc.clone(), r.grade))
        .collect();
    let grades: HashMap<&str, u8> = grades_owned.iter().map(|(k, &v)| (k.as_str(), v)).collect();
    let relevant_stems: HashSet<&str> = grades_owned
        .iter()
        .filter(|&(_, &g)| g >= 1)
        .map(|(s, _)| s.as_str())
        .collect();

    let (titles, truncated): (Vec<String>, bool) =
        match think(stores, embedder, encoder, &AttachedViews(stores), args).await {
            Ok(resp) => (
                resp.results.iter().map(|e| e.title().to_string()).collect(),
                resp.truncated,
            ),
            Err(e) => {
                // Still score zero so the gate fails, but make a harness failure
                // distinguishable from a retrieval-quality collapse.
                eprintln!("brain-evals: query {}: think() failed: {e}", spec.id);
                (vec![], false)
            }
        };
    let stems = titles_to_stems(&titles, title_to_stem);

    QueryResult {
        id: spec.id.clone(),
        query: spec.query.clone(),
        recall_5: recall_at_k(&stems, &relevant_stems, 5),
        recall_10: recall_at_k(&stems, &relevant_stems, 10),
        mrr: mrr(&stems, &relevant_stems),
        ndcg_10: ndcg_at_k(&stems, &grades, 10),
        returned: titles.len(),
        truncated,
    }
}
