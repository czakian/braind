//! Retrieval metrics: nDCG@k (graded), recall@k, MRR (§2.10 eval harness).

use std::collections::{HashMap, HashSet};

/// nDCG@k with graded relevance. IDCG normalises by the best possible ranking.
pub fn ndcg_at_k(retrieved: &[&str], grades: &HashMap<&str, u8>, k: usize) -> f64 {
    let d = compute_dcg(retrieved, grades, k);
    // Ideal order: sort grade keys descending.
    let mut ideal_order: Vec<&str> = grades.keys().copied().collect();
    ideal_order.sort_by(|a, b| grades[b].cmp(&grades[a]));
    let idcg = compute_dcg(&ideal_order, grades, k);
    if idcg == 0.0 {
        0.0
    } else {
        d / idcg
    }
}

fn compute_dcg(retrieved: &[&str], grades: &HashMap<&str, u8>, k: usize) -> f64 {
    retrieved
        .iter()
        .take(k)
        .enumerate()
        .map(|(i, &doc)| {
            let g = *grades.get(doc).unwrap_or(&0) as f64;
            g / (i as f64 + 2.0).log2()
        })
        .sum()
}

/// Recall@k: fraction of grade≥1 relevant docs found in top-k.
pub fn recall_at_k(retrieved: &[&str], relevant_stems: &HashSet<&str>, k: usize) -> f64 {
    if relevant_stems.is_empty() {
        return 0.0;
    }
    let hits = retrieved
        .iter()
        .take(k)
        .filter(|&&d| relevant_stems.contains(d))
        .count();
    hits as f64 / relevant_stems.len() as f64
}

/// MRR: 1/rank of the first hit (grade≥1); 0.0 if no hit.
pub fn mrr(retrieved: &[&str], relevant_stems: &HashSet<&str>) -> f64 {
    for (i, &doc) in retrieved.iter().enumerate() {
        if relevant_stems.contains(doc) {
            return 1.0 / (i as f64 + 1.0);
        }
    }
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndcg_perfect_hit_at_rank_1() {
        let grades: HashMap<&str, u8> = [("a", 2)].into();
        // DCG = IDCG = 2/log2(2) → nDCG = 1.
        let result = ndcg_at_k(&["a"], &grades, 10);
        assert!((result - 1.0).abs() < 1e-9, "got {result}");
    }

    #[test]
    fn ndcg_hit_at_rank_2() {
        let grades: HashMap<&str, u8> = [("a", 2)].into();
        // Rank 2 (0-indexed i=1): gain = 2/log2(3); IDCG = 2/log2(2).
        let result = ndcg_at_k(&["x", "a"], &grades, 10);
        let expected = (2.0_f64 / 3.0_f64.log2()) / (2.0_f64 / 2.0_f64.log2());
        assert!(
            (result - expected).abs() < 1e-9,
            "got {result}, expected {expected}"
        );
    }

    #[test]
    fn ndcg_no_relevant_set() {
        let grades: HashMap<&str, u8> = HashMap::new();
        assert_eq!(ndcg_at_k(&["a", "b"], &grades, 5), 0.0);
    }

    #[test]
    fn recall_empty_relevant_set() {
        let relevant: HashSet<&str> = HashSet::new();
        assert_eq!(recall_at_k(&["a", "b"], &relevant, 5), 0.0);
    }

    #[test]
    fn recall_no_hits() {
        let relevant: HashSet<&str> = ["x"].into();
        assert_eq!(recall_at_k(&["a", "b"], &relevant, 5), 0.0);
    }

    #[test]
    fn recall_partial() {
        let relevant: HashSet<&str> = ["a", "b"].into();
        let result = recall_at_k(&["a", "c", "d"], &relevant, 5);
        assert!((result - 0.5).abs() < 1e-9, "got {result}");
    }

    #[test]
    fn mrr_first_hit_at_rank_3() {
        let relevant: HashSet<&str> = ["c"].into();
        let result = mrr(&["a", "b", "c", "d"], &relevant);
        assert!((result - 1.0 / 3.0).abs() < 1e-9, "got {result}");
    }

    #[test]
    fn mrr_no_hit() {
        let relevant: HashSet<&str> = ["z"].into();
        assert_eq!(mrr(&["a", "b"], &relevant), 0.0);
    }

    #[test]
    fn mrr_empty_relevant() {
        let relevant: HashSet<&str> = HashSet::new();
        assert_eq!(mrr(&["a"], &relevant), 0.0);
    }
}
