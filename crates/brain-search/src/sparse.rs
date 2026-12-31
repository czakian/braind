//! M5 sparse/lexical leg: in-crate BM25 over chunk text (+ breadcrumb).
//!
//! Decision (M5 step 1): BGE-M3 sparse extraction was rejected for this
//! milestone — `candle_embed.rs` loads bge-m3 for dense CLS only and a
//! separate ColBERT model; no sparse head is loaded or validated. A local
//! BM25 leg needs no model, no persisted index and no migration: scores are
//! derived at query time from the stored chunk text, so old code ignores it
//! and flag-off is the dense-only path. `LEXICAL_FORMAT` versions the
//! tokenizer/scoring so a future persisted index can stamp it beside the
//! vector format.

/// Version of the lexical tokenizer + BM25 scoring.
pub const LEXICAL_FORMAT: i32 = 1;
/// BM25 saturation / length-normalisation constants.
pub const BM25_K1: f32 = 1.2;
pub const BM25_B: f32 = 0.75;

/// Whether the sparse leg runs (M5 flag, §3.5: opt-in until accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SparseMode {
    On,
    #[default]
    Off,
}

impl SparseMode {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("on") | Some("sparse") | Some("bm25") | Some("1") | Some("true") => Self::On,
            _ => Self::Off,
        }
    }
    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_SPARSE").ok().as_deref())
    }
    pub fn enabled(self) -> bool {
        self == Self::On
    }
}

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "how", "i", "in", "is", "it",
    "of", "on", "or", "that", "the", "to", "what", "when", "where", "which", "who", "why", "with",
    "you", "your", "do", "does", "should",
];

/// The one tokenizer for index and query paths (parity is load-bearing):
/// lowercase, split on anything that is not alphanumeric/`_`/`-`, drop
/// stopwords and single characters.
pub fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| t.len() > 1 && !STOPWORDS.contains(t))
        .map(|t| t.to_string())
        .collect()
}

/// BM25 scores for `docs` against `query`. Empty/punctuation/stopword-only
/// queries and non-finite results score `None` (neutral, dense-only).
pub fn bm25_scores(query: &str, docs: &[String]) -> Vec<Option<f32>> {
    let q = tokenize(query);
    if q.is_empty() || docs.is_empty() {
        return vec![None; docs.len()];
    }
    let doc_tokens: Vec<Vec<String>> = docs.iter().map(|d| tokenize(d)).collect();
    let n = docs.len() as f32;
    let avgdl = doc_tokens.iter().map(|d| d.len() as f32).sum::<f32>() / n.max(1.0);
    let avgdl = if avgdl > 0.0 { avgdl } else { 1.0 };

    // Precompute document frequency once per unique query term in O(D * avgdl)
    // instead of rescanning the corpus per (doc, query_term).
    let q_unique: std::collections::HashSet<&str> = q.iter().map(String::as_str).collect();
    let mut dfs: std::collections::HashMap<&str, f32> =
        std::collections::HashMap::with_capacity(q_unique.len());
    let mut seen_in_doc: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for doc in &doc_tokens {
        seen_in_doc.clear();
        for tok in doc {
            let s = tok.as_str();
            if q_unique.contains(s) && seen_in_doc.insert(s) {
                *dfs.entry(s).or_insert(0.0) += 1.0;
            }
        }
    }

    doc_tokens
        .iter()
        .map(|doc| {
            if doc.is_empty() {
                return None;
            }
            let dl = doc.len() as f32;
            let mut score = 0.0f32;
            for term in &q {
                let tf = doc.iter().filter(|t| *t == term).count() as f32;
                if tf == 0.0 {
                    continue;
                }
                let df = dfs.get(term.as_str()).copied().unwrap_or(0.0);
                let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
                score += idf * (tf * (BM25_K1 + 1.0))
                    / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * dl / avgdl));
            }
            if score > 0.0 && score.is_finite() {
                Some(score)
            } else {
                None
            }
        })
        .collect()
}

/// Z-score helper matching the blend style in `think`: population mean/sd,
/// non-finite inputs excluded and scored neutrally (0).
pub fn zscore(value: Option<f32>, mean: f32, sd: f32) -> f32 {
    match value {
        Some(v) if v.is_finite() && sd > 1e-6 => (v - mean) / sd,
        _ => 0.0,
    }
}

/// Z-scores for a whole candidate pool, where a missing/non-finite
/// score counts as 0.0 in the population. Scoring only the hit
/// sub-population would give a lone hit sd=0 (no boost at all) and
/// push weak hits below zero-match candidates; over the full pool a
/// lone hit is positive and every hit outranks a non-hit.
pub fn zscore_pool(values: &[Option<f32>]) -> Vec<f32> {
    let pool: Vec<f32> = values
        .iter()
        .map(|v| v.filter(|x| x.is_finite()).unwrap_or(0.0))
        .collect();
    let n = pool.len() as f32;
    if n == 0.0 {
        return Vec::new();
    }
    let mean = pool.iter().sum::<f32>() / n;
    let var = (pool.iter().map(|x| x * x).sum::<f32>() / n - mean * mean).max(0.0);
    let sd = var.sqrt();
    if sd <= 1e-6 {
        return vec![0.0; pool.len()];
    }
    pool.iter().map(|v| (v - mean) / sd).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_parity_and_stopwords() {
        assert_eq!(
            tokenize("Budget_Tokens, cursor!"),
            tokenize("budget_tokens cursor")
        );
        assert!(tokenize("!!! ???").is_empty());
        assert!(tokenize("how do I").is_empty() || tokenize("the and of").is_empty());
        assert_eq!(tokenize("state-of-the-art"), vec!["state", "art"]);
    }

    #[test]
    fn bm25_exact_term_wins_and_missing_is_neutral() {
        let docs = vec![
            "generic discussion of memory and recall".to_string(),
            "budget_tokens cursor paging envelopes".to_string(),
            "another unrelated note about cooking".to_string(),
        ];
        let s = bm25_scores("budget_tokens cursor", &docs);
        assert!(s[1].unwrap() > s[0].unwrap_or(0.0));
        assert_eq!(s[2], None);
        // Ties: identical docs score identically.
        let tied = bm25_scores("cursor", &["cursor paging".into(), "cursor paging".into()]);
        assert_eq!(tied[0], tied[1]);
    }

    #[test]
    fn bm25_empty_and_nonfinite_are_neutral() {
        assert_eq!(bm25_scores("!!!", &["hello world".into()]), vec![None]);
        assert_eq!(bm25_scores("hello", &[]), Vec::<Option<f32>>::new());
        assert_eq!(zscore(Some(f32::NAN), 0.0, 1.0), 0.0);
        assert_eq!(zscore(None, 0.0, 1.0), 0.0);
        assert_eq!(SparseMode::parse(None), SparseMode::Off);
        assert_eq!(SparseMode::parse(Some("on")), SparseMode::On);
    }

    #[test]
    fn zscore_pool_boosts_lone_hit_and_ranks_weak_hit_above_miss() {
        // Lone hit in a pool of misses: must get a positive score,
        // not collapse to 0 (hits-only population has sd=0).
        let z = zscore_pool(&[Some(2.0), None, None, None]);
        assert!(z[0] > 0.0, "{z:?}");
        assert!(z[1] < 0.0 && z[1] == z[3], "{z:?}");
        // Weak hit still outranks a zero-match candidate.
        let z = zscore_pool(&[Some(3.0), Some(0.5), None]);
        assert!(z[0] > z[1] && z[1] > z[2], "{z:?}");
        // No hits at all: neutral everywhere.
        assert_eq!(zscore_pool(&[None, None]), vec![0.0, 0.0]);
    }

    #[test]
    fn bm25_scores_multi_term_documents_across_varying_lengths() {
        let docs = vec![
            "alpha beta gamma".to_string(),
            "alpha only filler words here and more filler words".to_string(),
            "beta gamma".to_string(),
            "unrelated document text".to_string(),
        ];
        let scores = bm25_scores("alpha beta gamma", &docs);
        assert!(scores[0].unwrap() > scores[2].unwrap());
        assert!(scores[2].unwrap() > scores[1].unwrap());
        assert_eq!(scores[3], None);
    }
}
