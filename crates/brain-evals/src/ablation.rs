//! M7 per-stage ablation & blend calibration (IMPROVEMENT-MILESTONES §4 M7).
//! Arms differ only in `BlendConfig`, the M5 `sparse` flag and the
//! breadcrumb embed format. The hash path runs the baselines, the tuning
//! arms and a coarse grid of `W_MAXSIM` × `TOP_K`; the production encoders
//! run the baselines around the shipped constants and the tuning arms (see
//! main.rs `--ablate --candle`). `full-blend` is the blend `think` ships
//! for the dense model of the run: every arm set takes that model's share
//! of the relevance weight (`brain_embed::dense_rank_share`).

use std::collections::HashMap;

use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::{AttachedBrain, BlendConfig};
use serde::Serialize;

use crate::eval::{agg, run_query_cfg, AggMetrics, QueryResult, QuerySpec};

#[derive(Debug, Clone, Serialize)]
pub struct Arm {
    pub name: String,
    pub sparse: bool,
    /// Search the corpus embedded with heading breadcrumbs.
    pub breadcrumb: bool,
    #[serde(serialize_with = "ser_cfg")]
    pub blend: BlendConfig,
}

impl Arm {
    /// An arm over the corpus embedded without breadcrumbs.
    fn new(name: impl Into<String>, sparse: bool, blend: BlendConfig) -> Self {
        Arm {
            name: name.into(),
            sparse,
            breadcrumb: false,
            blend,
        }
    }
}

fn ser_cfg<S: serde::Serializer>(c: &BlendConfig, s: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeStruct;
    let mut st = s.serialize_struct("BlendConfig", 9)?;
    st.serialize_field("top_k", &c.top_k)?;
    st.serialize_field("w_maxsim", &c.w_maxsim)?;
    st.serialize_field("w_confidence", &c.w_confidence)?;
    st.serialize_field("w_recency", &c.w_recency)?;
    st.serialize_field("w_utility", &c.w_utility)?;
    st.serialize_field("w_sparse", &c.w_sparse)?;
    st.serialize_field("w_dense", &c.w_dense)?;
    st.serialize_field("dense_only", &c.dense_only)?;
    st.serialize_field("use_maxsim", &c.use_maxsim)?;
    st.end()
}

/// The full blend under a dense model whose rank share is `share`.
fn full(sparse: bool, share: f32) -> BlendConfig {
    BlendConfig::full(sparse).with_dense(share)
}

/// The pre-registered ablation arms (spec §4 M7 scope).
pub fn arms(share: f32) -> Vec<Arm> {
    let mut v = vec![
        Arm::new("dense-only", false, BlendConfig::dense_only()),
        Arm::new("dense+maxsim", false, BlendConfig::maxsim_only()),
        Arm::new("dense+sparse", true, BlendConfig::dense_sparse()),
        Arm::new("full-blend", false, full(false, share)),
        Arm::new("full-blend+sparse", true, full(true, share)),
    ];
    for prior in ["confidence", "recency", "utility"] {
        v.push(Arm::new(
            format!("full-minus-{prior}"),
            false,
            BlendConfig::without_prior(false, prior).with_dense(share),
        ));
    }
    v
}

/// The arms ranking defaults are chosen between, each a departure from
/// `full-blend` (pool 100, shipped weights, no lexical leg, no breadcrumb):
/// (name, pool size, weight of the dense score within the share it splits
/// with MaxSim, lexical leg, breadcrumb embedding). `None` keeps the
/// shipped dense weight, and an arm that names the shipped weight is left
/// out of the run: it would repeat `full-blend`. A lexical arm starts from
/// the lexical weights of `full-blend+sparse`.
const TUNING: &[(&str, usize, Option<f32>, bool, bool)] = &[
    ("pool-25", 25, None, false, false),
    ("pool-50", 50, None, false, false),
    ("dense-0.00", 100, Some(0.0), false, false),
    ("dense-0.15", 100, Some(0.15), false, false),
    ("dense-0.30", 100, Some(0.30), false, false),
    ("dense-0.45", 100, Some(0.45), false, false),
    ("dense-0.60", 100, Some(0.60), false, false),
    ("breadcrumb", 100, None, false, true),
    ("dense-0.00+sparse", 100, Some(0.0), true, false),
    ("dense-0.30+sparse", 100, Some(0.30), true, false),
    ("pool-25+sparse", 25, None, true, false),
    ("pool-25+sparse+breadcrumb", 25, None, true, true),
    ("dense-0.15+pool-25+sparse", 25, Some(0.15), true, false),
    ("dense-0.15+pool-50+sparse", 50, Some(0.15), true, false),
];

pub fn tuning(share: f32) -> Vec<Arm> {
    TUNING
        .iter()
        .filter(|(_, _, dense, _, _)| *dense != Some(share))
        .map(|&(name, pool, dense, sparse, breadcrumb)| Arm {
            breadcrumb,
            ..Arm::new(
                name,
                sparse,
                full(sparse, dense.unwrap_or(share)).with_top_k(pool),
            )
        })
        .collect()
}

/// Coarse grid: W_MAXSIM × TOP_K on the full (non-sparse) blend with no
/// dense share.
pub fn grid() -> Vec<Arm> {
    let mut v = Vec::new();
    for w in [0.0f32, 0.3, 0.5, 0.7, 0.9, 1.0] {
        for k in [10usize, 25, 50, 100] {
            v.push(Arm::new(
                format!("grid-w{w}-k{k}"),
                false,
                BlendConfig::full(false).with_w_maxsim(w).with_top_k(k),
            ));
        }
    }
    v
}

/// The production-encoder run: the shipped blend, the arms that bracket
/// it, and the tuning arms.
pub fn shortlist(share: f32) -> Vec<Arm> {
    let mut v = vec![
        Arm::new("dense-only", false, BlendConfig::dense_only()),
        Arm::new("dense+maxsim", false, BlendConfig::maxsim_only()),
        Arm::new("dense+sparse", true, BlendConfig::dense_sparse()),
        Arm::new("full-blend", false, full(false, share)),
        Arm::new("full-blend+sparse", true, full(true, share)),
        Arm::new(
            "grid-w0.5-k100",
            false,
            BlendConfig::full(false).with_w_maxsim(0.5),
        ),
        Arm::new(
            "grid-w0.9-k100",
            false,
            BlendConfig::full(false).with_w_maxsim(0.9),
        ),
    ];
    v.extend(tuning(share));
    v
}

#[derive(Serialize)]
pub struct ArmResult {
    pub arm: String,
    pub sparse: bool,
    pub breadcrumb: bool,
    #[serde(serialize_with = "ser_cfg")]
    pub blend: BlendConfig,
    pub top_k: usize,
    pub w_maxsim: f32,
    pub aggregate: AggMetrics,
    pub per_query: Vec<QueryResult>,
    /// Worst nDCG regressions vs `full-blend` (same embedder), named.
    pub worst_vs_full: Vec<String>,
}

/// Run every arm: `plain` holds the corpus embedded without heading
/// breadcrumbs, `breadcrumb` the same corpus embedded with them.
pub async fn run_arms(
    plain: &[AttachedBrain<'_>],
    breadcrumb: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    queries: &[QuerySpec],
    title_to_stem: &HashMap<String, String>,
    arms: &[Arm],
) -> Vec<ArmResult> {
    let mut out = Vec::new();
    let mut full_ndcg: HashMap<String, f64> = HashMap::new();
    for arm in arms {
        let stores = if arm.breadcrumb { breadcrumb } else { plain };
        let mut per = Vec::new();
        for spec in queries {
            per.push(
                run_query_cfg(
                    stores,
                    embedder,
                    encoder,
                    spec,
                    title_to_stem,
                    arm.sparse,
                    arm.blend,
                )
                .await,
            );
        }
        if arm.name == "full-blend" {
            full_ndcg = per.iter().map(|r| (r.id.clone(), r.ndcg_10)).collect();
        }
        out.push(ArmResult {
            arm: arm.name.clone(),
            sparse: arm.sparse,
            breadcrumb: arm.breadcrumb,
            blend: arm.blend,
            top_k: arm.blend.top_k,
            w_maxsim: arm.blend.w_maxsim,
            aggregate: agg(&per),
            per_query: per,
            worst_vs_full: vec![],
        });
    }
    for r in &mut out {
        if r.arm == "full-blend" || full_ndcg.is_empty() {
            continue;
        }
        let mut deltas: Vec<(String, f64)> = r
            .per_query
            .iter()
            .filter_map(|q| full_ndcg.get(&q.id).map(|f| (q.id.clone(), q.ndcg_10 - f)))
            .collect();
        deltas.sort_by(|a, b| a.1.total_cmp(&b.1));
        r.worst_vs_full = deltas
            .into_iter()
            .take(3)
            .filter(|(_, d)| *d < -0.001)
            .map(|(id, d)| format!("{id}:{d:+.3}"))
            .collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arms_differ_only_in_stated_knob() {
        let a = arms(0.0);
        assert_eq!(a.len(), 8);
        let full = BlendConfig::full(false);
        for loo in a.iter().filter(|x| x.name.starts_with("full-minus-")) {
            // LOO arms: same top_k/sparse flag as full, exactly one prior zeroed.
            assert_eq!(loo.blend.top_k, full.top_k);
            assert!(!loo.sparse);
            let zeroed = [
                loo.blend.w_confidence,
                loo.blend.w_recency,
                loo.blend.w_utility,
            ]
            .iter()
            .filter(|w| **w == 0.0)
            .count();
            assert_eq!(zeroed, 1, "{}", loo.name);
        }
        // dense-only and dense+maxsim share the full pool size.
        assert_eq!(a[0].blend.top_k, full.top_k);
        assert_eq!(a[1].blend.top_k, full.top_k);
        // All arms distinct; dense+sparse has no MaxSim and no priors.
        let mut seen = std::collections::HashSet::new();
        for arm in &a {
            assert!(
                seen.insert(format!("{:?}|{}", arm.blend, arm.sparse)),
                "duplicate {}",
                arm.name
            );
        }
        let ds = &a[2];
        assert_eq!(ds.name, "dense+sparse");
        assert!(
            !ds.blend.use_maxsim
                && ds.blend.w_maxsim == 0.0
                && ds.blend.w_dense > 0.0
                && ds.blend.w_sparse > 0.0
                && ds.blend.w_confidence == 0.0
        );
        // Grid is on the simplex and w=1 equals maxsim_only.
        for g in grid() {
            let s = g.blend.w_maxsim
                + g.blend.w_confidence
                + g.blend.w_recency
                + g.blend.w_utility
                + g.blend.w_sparse
                + g.blend.w_dense;
            assert!((s - 1.0).abs() < 1e-5, "{} sum {s}", g.name);
        }
        assert_eq!(
            BlendConfig::full(false).with_w_maxsim(1.0),
            BlendConfig::maxsim_only()
        );
        assert_eq!(
            BlendConfig::full(false).with_w_maxsim(2.0),
            BlendConfig::maxsim_only()
        );
        // Grid covers the inherited point.
        assert!(grid()
            .iter()
            .any(|g| g.blend.w_maxsim == 0.7 && g.blend.top_k == 100));
        assert_eq!(grid().len(), 24);
        // A run names each arm once and holds no configuration twice,
        // whichever share of the relevance weight the dense model has.
        for share in [0.0, 0.30] {
            for run in [
                shortlist(share),
                [arms(share), tuning(share), grid()].concat(),
            ] {
                let mut names = std::collections::HashSet::new();
                assert!(run.iter().all(|a| names.insert(a.name.clone())));
            }
            let mut configs = std::collections::HashSet::new();
            assert!(
                shortlist(share).iter().all(|a| configs.insert(format!(
                    "{:?}|{}|{}",
                    a.blend, a.sparse, a.breadcrumb
                ))),
                "share {share}"
            );
            // `full-blend` carries the shipped dense weight; the tuning
            // arms are the other weights.
            let full = shortlist(share)
                .into_iter()
                .find(|a| a.name == "full-blend")
                .unwrap();
            assert_eq!(full.blend, BlendConfig::full(false).with_dense(share));
            let named = |name: &str| tuning(share).iter().any(|a| a.name == name);
            assert_eq!(named("dense-0.00"), share != 0.0);
            assert_eq!(named("dense-0.30"), share != 0.30);
            assert!(named("dense-0.15") && named("dense-0.45") && named("pool-25"));
            // Moving weight to the dense score keeps the blend on the simplex.
            for arm in tuning(share) {
                let b = arm.blend;
                let s = b.w_maxsim
                    + b.w_confidence
                    + b.w_recency
                    + b.w_utility
                    + b.w_sparse
                    + b.w_dense;
                assert!((s - 1.0).abs() < 1e-5, "{} sum {s}", arm.name);
            }
        }
        // Empty/degenerate grid entries are clamped, never zero pool.
        assert!(grid()
            .iter()
            .all(|g| g.blend.top_k >= 1 && g.blend.w_maxsim.is_finite()));
    }
}
