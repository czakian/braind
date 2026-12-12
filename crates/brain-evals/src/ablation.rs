//! M7 per-stage ablation & blend calibration (IMPROVEMENT-MILESTONES §4 M7).
//! Arms differ only in `BlendConfig` (+ the M5 `sparse` flag); grid sweeps
//! `W_MAXSIM` and `TOP_K` coarsely. Hash path runs the full grid; candle
//! runs a shortlist (see main.rs `--ablate --candle`).

use std::collections::HashMap;

use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::{AttachedBrain, BlendConfig};
use serde::Serialize;

use crate::eval::{agg, run_query_cfg, AggMetrics, QueryResult, QuerySpec};

#[derive(Debug, Clone, Serialize)]
pub struct Arm {
    pub name: String,
    pub sparse: bool,
    #[serde(serialize_with = "ser_cfg")]
    pub blend: BlendConfig,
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

/// The pre-registered ablation arms (spec §4 M7 scope).
pub fn arms() -> Vec<Arm> {
    let mut v = vec![
        Arm {
            name: "dense-only".into(),
            sparse: false,
            blend: BlendConfig::dense_only(),
        },
        Arm {
            name: "dense+maxsim".into(),
            sparse: false,
            blend: BlendConfig::maxsim_only(),
        },
        Arm {
            name: "dense+sparse".into(),
            sparse: true,
            blend: BlendConfig::dense_sparse(),
        },
        Arm {
            name: "full-blend".into(),
            sparse: false,
            blend: BlendConfig::full(false),
        },
        Arm {
            name: "full-blend+sparse".into(),
            sparse: true,
            blend: BlendConfig::full(true),
        },
    ];
    for prior in ["confidence", "recency", "utility"] {
        v.push(Arm {
            name: format!("full-minus-{prior}"),
            sparse: false,
            blend: BlendConfig::without_prior(false, prior),
        });
    }
    v
}

/// Coarse grid: W_MAXSIM × TOP_K on the full (non-sparse) blend.
pub fn grid() -> Vec<Arm> {
    let mut v = Vec::new();
    for w in [0.0f32, 0.3, 0.5, 0.7, 0.9, 1.0] {
        for k in [10usize, 25, 50, 100] {
            v.push(Arm {
                name: format!("grid-w{w}-k{k}"),
                sparse: false,
                blend: BlendConfig::full(false).with_w_maxsim(w).with_top_k(k),
            });
        }
    }
    v
}

/// Candle shortlist: inherited constants + the arms that bracket them.
/// Used by the `candle-perf` build of the eval binary.
#[allow(dead_code)]
pub fn shortlist() -> Vec<Arm> {
    vec![
        Arm {
            name: "dense-only".into(),
            sparse: false,
            blend: BlendConfig::dense_only(),
        },
        Arm {
            name: "dense+maxsim".into(),
            sparse: false,
            blend: BlendConfig::maxsim_only(),
        },
        Arm {
            name: "dense+sparse".into(),
            sparse: true,
            blend: BlendConfig::dense_sparse(),
        },
        Arm {
            name: "full-blend".into(),
            sparse: false,
            blend: BlendConfig::full(false),
        },
        Arm {
            name: "full-blend+sparse".into(),
            sparse: true,
            blend: BlendConfig::full(true),
        },
        Arm {
            name: "grid-w0.5-k100".into(),
            sparse: false,
            blend: BlendConfig::full(false).with_w_maxsim(0.5),
        },
        Arm {
            name: "grid-w0.9-k100".into(),
            sparse: false,
            blend: BlendConfig::full(false).with_w_maxsim(0.9),
        },
        Arm {
            name: "grid-w0.7-k25".into(),
            sparse: false,
            blend: BlendConfig::full(false).with_top_k(25),
        },
    ]
}

#[derive(Serialize)]
pub struct ArmResult {
    pub arm: String,
    pub sparse: bool,
    #[serde(serialize_with = "ser_cfg")]
    pub blend: BlendConfig,
    pub top_k: usize,
    pub w_maxsim: f32,
    pub aggregate: AggMetrics,
    pub per_query: Vec<QueryResult>,
    /// Worst nDCG regressions vs `full-blend` (same embedder), named.
    pub worst_vs_full: Vec<String>,
}

pub async fn run_arms(
    stores: &[AttachedBrain<'_>],
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    queries: &[QuerySpec],
    title_to_stem: &HashMap<String, String>,
    arms: &[Arm],
) -> Vec<ArmResult> {
    let mut out = Vec::new();
    let mut full_ndcg: HashMap<String, f64> = HashMap::new();
    for arm in arms {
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
        let a = arms();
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
        // Empty/degenerate grid entries are clamped, never zero pool.
        assert!(grid()
            .iter()
            .all(|g| g.blend.top_k >= 1 && g.blend.w_maxsim.is_finite()));
    }
}
