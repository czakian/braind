//! brain-evals: scored retrieval eval harness (PLAN 2.10).
//!
//! Run from workspace root: `cargo run -p brain-evals [-- --gate <f64>]`
//!
//! Each run writes its result file under `evals/results/`, or to the path
//! named by `--out`.
//!
//! `--ablate`, `--candle-ab` and `--candle-exact-probe` replace the default
//! run. In them `--gate` applies to the arm that ships; a flag a mode cannot
//! honour is refused, never ignored.

mod ablation;
mod corpus;
mod decide_suite;
mod eval;
mod metrics;
mod suites;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_search::AttachedBrain;
use serde::Serialize;

use crate::eval::{
    agg, run_query_agent_view, run_query_sparse, AggMetrics, QueryResult, QuerySpec,
};

#[derive(Serialize)]
struct Output {
    timestamp: String,
    aggregate: AggOutput,
    per_query: Vec<QueryResult>,
    agent_view_per_query: Vec<QueryResult>,
    navigation: suites::NavReport,
    routing: suites::RouteReport,
    temporal: suites::TemporalReport,
    lifecycle: suites::LifecycleReport,
    portability: suites::PortabilityReport,
    public: suites::PublicReport,
    decide: decide_suite::DecideReport,
}

#[derive(Serialize)]
struct AggOutput {
    /// Ranking at depth k: the gated figures.
    hash: AggMetrics,
    /// The same queries under the default page budget.
    agent_view: AggMetrics,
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
        "\n{:<8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>9}",
        "id", "R@5", "R@10", "MRR", "nDCG@10", "returned", "truncated"
    );
    println!("{}", "-".repeat(65));
    for r in results {
        println!(
            "{:<8} {:>8.3} {:>8.3} {:>8.3} {:>8.3} {:>8} {:>9}",
            r.id, r.recall_5, r.recall_10, r.mrr, r.ndcg_10, r.returned, r.truncated,
        );
    }
    println!("{}", "-".repeat(65));
    println!(
        "{:<8} {:>8.3} {:>8.3} {:>8.3} {:>8.3}",
        "AGGREGATE", agg.recall_5, agg.recall_10, agg.mrr, agg.ndcg_10,
    );
}

#[tokio::main]
async fn main() {
    // Parse --gate / --nav-gate / --route-gate / --decide-gate <f64> and flags.
    let mut gate: Option<f64> = None;
    let mut nav_gate: Option<f64> = None;
    let mut route_gate: Option<f64> = None;
    let mut decide_gate: Option<f64> = None;
    let mut fixtures = false;
    let mut live_decide = false;
    let mut sparse = false;
    let mut ablate = false;
    let mut candle = false;
    let mut candle_ab = false;
    let mut candle_exact_probe = false;
    let mut candle_exact = false;
    let mut out_path: Option<PathBuf> = None;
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
            "--decide-gate" => {
                decide_gate = Some(floor(
                    "--decide-gate",
                    "decide+triage pass-rate floor",
                    &mut args_iter,
                ))
            }
            "--live-decide" => live_decide = true,
            "--out" => {
                out_path = Some(args_iter.next().map(PathBuf::from).unwrap_or_else(|| {
                    eprintln!("brain-evals: --out requires a value (result file path)");
                    std::process::exit(2);
                }))
            }
            // Load the frozen snapshot under crates/brain-evals/fixtures instead
            // of the live corpus, so the retrieval-code gate is stable across
            // prompt edits (§1f).
            "--fixtures" => fixtures = true,
            "--sparse" => sparse = true,
            "--ablate" => ablate = true,
            "--candle" => candle = true,
            "--candle-ab" => candle_ab = true,
            "--candle-exact-probe" => candle_exact_probe = true,
            "--candle-exact" => candle_exact = true,
            // The v0 in-memory index and its --lance switch are gone: the
            // partition store is the only retrieval path (matched v0 to
            // four decimals before the switch; that number is the floor).
            "--lance" => {}
            other => {
                eprintln!("brain-evals: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }

    let modes = [
        ("--ablate", ablate),
        ("--candle-ab", candle_ab),
        ("--candle-exact-probe", candle_exact_probe),
    ];
    let mode_names: Vec<&str> = modes.iter().filter(|m| m.1).map(|m| m.0).collect();
    let special_mode = !mode_names.is_empty();
    if candle_exact && !candle_ab {
        refuse("--candle-exact requires --candle-ab");
    }
    if fixtures && live_decide {
        refuse(
            "--fixtures cannot be combined with --live-decide (fixture mode is strictly offline)",
        );
    }
    if (decide_gate.is_some() || live_decide) && special_mode {
        refuse("--decide-gate and --live-decide cannot be combined with --ablate, --candle-ab, or --candle-exact-probe");
    }
    if (nav_gate.is_some() || route_gate.is_some()) && special_mode {
        refuse("--nav-gate and --route-gate cannot be combined with --ablate, --candle-ab, or --candle-exact-probe: those modes run neither suite");
    }
    if sparse && special_mode {
        refuse("--sparse cannot be combined with --ablate, --candle-ab, or --candle-exact-probe: their arms set the lexical leg");
    }
    if mode_names.len() > 1 {
        refuse(&format!(
            "{} are separate modes; pass one",
            mode_names.join(" and ")
        ));
    }
    if (candle || candle_ab || candle_exact_probe) && !cfg!(feature = "candle-perf") {
        refuse("--candle, --candle-ab and --candle-exact-probe run the production encoders, which this binary was built without; rebuild with --features candle-perf");
    }
    if candle && !ablate {
        refuse("--candle requires --ablate");
    }
    if (candle_exact || candle_exact_probe) && !fixtures {
        refuse("--candle-exact and --candle-exact-probe require --fixtures");
    }
    if candle_exact_probe && out_path.is_some() {
        refuse("--candle-exact-probe writes no result file; --out does not apply");
    }
    let root = find_root();
    println!("workspace root: {}", root.display());

    // The corpus + queries come from the frozen fixtures when --fixtures is set;
    // results still write under the live evals/results unless --out names a path.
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

    if ablate {
        // M7 ablation mode: identical fixtures, arms differ only in blend
        // and in the corpus embed format.
        let (embedder, encoder, embedder_desc, fname, arm_set): (
            Arc<dyn Embedder>,
            Arc<dyn LateInteractionEncoder>,
            String,
            &str,
            Vec<ablation::Arm>,
        ) = if candle {
            let models = production_encoders().await;
            let share = brain_embed::dense_rank_share(models.embedder.id());
            (
                models.embedder,
                models.encoder,
                models.desc,
                "ablation-candle.json",
                ablation::shortlist(share),
            )
        } else {
            let hash = Arc::new(embedder);
            let share = brain_embed::dense_rank_share(Embedder::id(hash.as_ref()));
            let mut arm_set = ablation::arms(share);
            arm_set.extend(ablation::tuning(share));
            arm_set.extend(ablation::grid());
            (
                hash.clone(),
                hash,
                "HashEmbedder(dim=64)".to_string(),
                "ablation.json",
                arm_set,
            )
        };
        // Both embed formats are explicit, so the arms do not depend on
        // BRAIND_EMBED_BREADCRUMB.
        let tmp = tempfile::tempdir().expect("tempdir");
        let (partition, knowledge) = build_partition_enc_fmt(
            tmp.path(),
            entries,
            embedder.as_ref(),
            encoder.as_ref(),
            Some(brain_embed::EMBED_TEXT_FORMAT_LEGACY),
        )
        .await;
        let tmp_crumb = tempfile::tempdir().expect("tempdir");
        let (crumb_partition, crumb_knowledge) = build_partition_enc_fmt(
            tmp_crumb.path(),
            corpus::load_corpus(&corpus_root).0,
            embedder.as_ref(),
            encoder.as_ref(),
            Some(brain_embed::EMBED_TEXT_FORMAT),
        )
        .await;
        let store = |partition, knowledge| AttachedBrain {
            brain: brain_store::BrainName::parse("eval").unwrap(),
            canonical: brain_store::BrainName::parse("eval").unwrap(),
            partition,
            knowledge,
            window_floor: None,
        };
        let results = ablation::run_arms(
            &[store(&partition, &knowledge)],
            &[store(&crumb_partition, &crumb_knowledge)],
            embedder.as_ref(),
            encoder.as_ref(),
            &queries,
            &title_to_stem,
            &arm_set,
        )
        .await;
        println!(
            "ablation ({embedder_desc}): {} records",
            knowledge.record_count().await.expect("count")
        );
        println!(
            "{:<28} {:>5} {:>6} {:>7} {:>6} {:>6} {:>8} {:>8} {:>8} {:>8}",
            "arm", "pool", "w_max", "w_dense", "sparse", "crumb", "R@5", "R@10", "MRR", "nDCG@10"
        );
        for r in &results {
            println!(
                "{:<28} {:>5} {:>6.2} {:>7.2} {:>6} {:>6} {:>8.3} {:>8.3} {:>8.3} {:>8.3}  worst_vs_full={}",
                r.arm,
                r.top_k,
                r.w_maxsim,
                r.blend.w_dense,
                r.sparse,
                r.breadcrumb,
                r.aggregate.recall_5,
                r.aggregate.recall_10,
                r.aggregate.mrr,
                r.aggregate.ndcg_10,
                r.worst_vs_full.join(",")
            );
        }
        let shipped = results
            .iter()
            .find(|r| r.arm == "full-blend")
            .map_or(f64::NAN, |r| r.aggregate.ndcg_10);
        let doc = serde_json::json!({"milestone":"M7","embedder":embedder_desc,"queries":queries.len(),"results":results});
        write_report(&result_path(&root, out_path, fname), &doc);
        if !gates_met(&[("nDCG@10", shipped, gate)]) {
            std::process::exit(1);
        }
        return;
    }

    if candle_exact_probe {
        // M5 fixture-construction probe: DENSE arms only (no sparse leg
        // is run), used to measure dense headroom before the fixture is
        // frozen and any sparse threshold is re-registered.
        use sha2::Digest;
        let models = production_encoders().await;
        println!("exact-probe embedder: {}", models.desc);
        let exact_path = corpus_root.join("evals/exact-queries.jsonl");
        let exact_queries = load_queries(&exact_path);
        if exact_queries.is_empty() {
            eprintln!("brain-evals: no exact queries in {}", exact_path.display());
            std::process::exit(1);
        }
        let qbytes = std::fs::read(&exact_path).expect("read exact queries");
        println!(
            "exact-probe queries: {} sha256:{:x}",
            exact_queries.len(),
            sha2::Sha256::digest(&qbytes)
        );
        let tmp_p = tempfile::tempdir().expect("tempdir");
        let (p, k) = build_partition_enc_fmt(
            tmp_p.path(),
            entries,
            models.embedder.as_ref(),
            models.encoder.as_ref(),
            Some(brain_embed::EMBED_TEXT_FORMAT_LEGACY),
        )
        .await;
        println!(
            "exact-probe partition: {} records",
            k.record_count().await.expect("count")
        );
        let stores = [AttachedBrain {
            brain: brain_store::BrainName::parse("eval").unwrap(),
            canonical: brain_store::BrainName::parse("eval").unwrap(),
            partition: &p,
            knowledge: &k,
            window_floor: None,
        }];
        let mut shipped = f64::NAN;
        for (aname, blend) in [
            ("dense-only", brain_search::BlendConfig::dense_only()),
            (
                "full",
                brain_search::BlendConfig::shipped(false, models.embedder.id()),
            ),
        ] {
            let mut per = Vec::new();
            for spec in &exact_queries {
                per.push(
                    crate::eval::run_query_cfg(
                        &stores,
                        models.embedder.as_ref(),
                        models.encoder.as_ref(),
                        spec,
                        &title_to_stem,
                        false,
                        blend,
                    )
                    .await,
                );
            }
            let aggregate = agg(&per);
            if aname == "full" {
                shipped = aggregate.ndcg_10;
            }
            println!(
                "exact-probe {aname} R@5={:.4} R@10={:.4} MRR={:.4} nDCG={:.4}",
                aggregate.recall_5, aggregate.recall_10, aggregate.mrr, aggregate.ndcg_10
            );
            for r in &per {
                println!(
                    "  {} R@5={:.3} R@10={:.3} MRR={:.3} nDCG={:.3} q={}",
                    r.id, r.recall_5, r.recall_10, r.mrr, r.ndcg_10, r.query
                );
            }
        }
        if !gates_met(&[("nDCG@10", shipped, gate)]) {
            std::process::exit(1);
        }
        return;
    }

    if candle_ab {
        use brain_search::BlendConfig;
        use sha2::Digest;
        let models = production_encoders().await;
        let desc = models.desc.clone();
        println!("candle-ab embedder: {desc}");
        let qbytes = std::fs::read(&queries_path).expect("read queries");
        let qsha = format!("{:x}", sha2::Sha256::digest(&qbytes));
        println!("queries: {} sha256:{qsha}", queries.len());
        // Arms: (arm_name, embed_format, sparse, blend)
        #[derive(Serialize)]
        struct AbArm {
            arm: String,
            embed_format: i32,
            sparse: bool,
            aggregate: AggMetrics,
            exact_slice: AggMetrics,
            weak_slice: AggMetrics,
            per_query: Vec<QueryResult>,
        }
        let slice = |per: &[QueryResult], ids: &[&str]| -> AggMetrics {
            let sub: Vec<QueryResult> = per
                .iter()
                .filter(|r| ids.contains(&r.id.as_str()))
                .cloned()
                .collect();
            if sub.is_empty() {
                AggMetrics {
                    recall_5: 0.0,
                    recall_10: 0.0,
                    mrr: 0.0,
                    ndcg_10: 0.0,
                }
            } else {
                agg(&sub)
            }
        };
        let mut ab_results: Vec<AbArm> = Vec::new();
        #[derive(Serialize)]
        struct ExactArm {
            arm: String,
            embed_format: i32,
            sparse: bool,
            aggregate: AggMetrics,
            per_query: Vec<QueryResult>,
        }
        // M5 non-ceiling exact fixture (frozen separately from the
        // 36-query set; sparse threshold re-registered in
        // M5-EVIDENCE before this run's sparse arms are judged).
        // Exact arms run only under the explicit --candle-exact flag
        // so an M4-only --candle-ab run cannot leak sparse results
        // before the freeze/registration protocol completes.
        let (exact_queries, exact_sha) = if candle_exact {
            let exact_path = corpus_root.join("evals/exact-queries.jsonl");
            let qs = load_queries(&exact_path);
            if qs.is_empty() {
                eprintln!("brain-evals: no exact queries in {}", exact_path.display());
                std::process::exit(1);
            }
            let exact_qbytes = std::fs::read(&exact_path).expect("read exact queries");
            let sha = format!("{:x}", sha2::Sha256::digest(&exact_qbytes));
            println!("exact queries: {} sha256:{sha}", qs.len());
            (qs, sha)
        } else {
            (Vec::new(), String::new())
        };
        let mut exact_results: Vec<ExactArm> = Vec::new();
        // Sparse tie-breaker: sparse at a small weight, other full
        // weights rescaled to keep the simplex sum at 1.0.
        // The blend that ships for these encoders.
        let dense_id = models.embedder.id().clone();
        let shipped = |sparse: bool| BlendConfig::shipped(sparse, &dense_id);
        let tiebreak = {
            let mut c = shipped(true);
            c.w_sparse = 0.03;
            let scale =
                0.97 / (c.w_maxsim + c.w_dense + c.w_confidence + c.w_recency + c.w_utility);
            c.w_maxsim *= scale;
            c.w_dense *= scale;
            c.w_confidence *= scale;
            c.w_recency *= scale;
            c.w_utility *= scale;
            c
        };
        for (fmt_label, fmt) in [
            ("legacy", brain_embed::EMBED_TEXT_FORMAT_LEGACY),
            ("breadcrumb", brain_embed::EMBED_TEXT_FORMAT),
            ("breadcrumb-append", 3),
            ("breadcrumb-conditional", 4),
            ("breadcrumb-scoped", 5),
        ] {
            let (entries2, _m2) = corpus::load_corpus(&corpus_root);
            let tmp2 = tempfile::tempdir().expect("tempdir");
            let (p, k) = build_partition_enc_fmt(
                tmp2.path(),
                entries2,
                models.embedder.as_ref(),
                models.encoder.as_ref(),
                Some(fmt),
            )
            .await;
            println!(
                "candle-ab {fmt_label} partition: {} records",
                k.record_count().await.expect("count")
            );
            let stores = [AttachedBrain {
                brain: brain_store::BrainName::parse("eval").unwrap(),
                canonical: brain_store::BrainName::parse("eval").unwrap(),
                partition: &p,
                knowledge: &k,
                window_floor: None,
            }];
            let arm_defs: Vec<(String, bool, BlendConfig)> = if fmt_label == "legacy" {
                vec![
                    ("legacy-dense-only".into(), false, BlendConfig::dense_only()),
                    ("legacy-full".into(), false, shipped(false)),
                    ("legacy-full+sparse".into(), true, shipped(true)),
                    ("legacy-full+sparse-tiebreak".into(), true, tiebreak),
                ]
            } else {
                vec![
                    (format!("{fmt_label}-full"), false, shipped(false)),
                    (format!("{fmt_label}-full+sparse"), true, shipped(true)),
                    (format!("{fmt_label}-full+sparse-tiebreak"), true, tiebreak),
                ]
            };
            for (aname, sp, blend) in arm_defs {
                let mut per = Vec::new();
                for spec in &queries {
                    per.push(
                        crate::eval::run_query_cfg(
                            &stores,
                            models.embedder.as_ref(),
                            models.encoder.as_ref(),
                            spec,
                            &title_to_stem,
                            sp,
                            blend,
                        )
                        .await,
                    );
                }
                let aggregate = agg(&per);
                let exact_slice = slice(&per, &["q034", "q035", "q036"]);
                let weak_slice = slice(&per, &["q001", "q006", "q031"]);
                println!("{aname:<28} fmt={fmt} sparse={sp} R@5={:.4} R@10={:.4} MRR={:.4} nDCG={:.4} exactR@10={:.4} weakNDCG={:.4}", aggregate.recall_5, aggregate.recall_10, aggregate.mrr, aggregate.ndcg_10, exact_slice.recall_10, weak_slice.ndcg_10);
                ab_results.push(AbArm {
                    arm: aname,
                    embed_format: fmt,
                    sparse: sp,
                    aggregate,
                    exact_slice,
                    weak_slice,
                    per_query: per,
                });
            }
            // M5 exact fixture arms on the legacy and scoped
            // partitions (the two embed formats under judgement).
            if candle_exact && (fmt_label == "legacy" || fmt_label == "breadcrumb-scoped") {
                let exact_defs: Vec<(String, bool, BlendConfig)> = vec![
                    (
                        format!("exact:{fmt_label}:dense-only"),
                        false,
                        BlendConfig::dense_only(),
                    ),
                    (format!("exact:{fmt_label}:full"), false, shipped(false)),
                    (
                        format!("exact:{fmt_label}:full+sparse"),
                        true,
                        shipped(true),
                    ),
                    (
                        format!("exact:{fmt_label}:full+sparse-tiebreak"),
                        true,
                        tiebreak,
                    ),
                    // Attribution-clean sparse arm (M5 re-check):
                    // dense+sparse with MaxSim and priors held at
                    // zero, so its margin over dense-only is the
                    // sparse leg alone, not ColBERT MaxSim.
                    (
                        format!("exact:{fmt_label}:dense+sparse"),
                        true,
                        BlendConfig::dense_sparse(),
                    ),
                ];
                for (aname, sp, blend) in exact_defs {
                    let mut per = Vec::new();
                    for spec in &exact_queries {
                        per.push(
                            crate::eval::run_query_cfg(
                                &stores,
                                models.embedder.as_ref(),
                                models.encoder.as_ref(),
                                spec,
                                &title_to_stem,
                                sp,
                                blend,
                            )
                            .await,
                        );
                    }
                    let aggregate = agg(&per);
                    println!(
                        "{aname:<42} R@5={:.4} R@10={:.4} MRR={:.4} nDCG={:.4}",
                        aggregate.recall_5, aggregate.recall_10, aggregate.mrr, aggregate.ndcg_10
                    );
                    exact_results.push(ExactArm {
                        arm: aname,
                        embed_format: fmt,
                        sparse: sp,
                        aggregate,
                        per_query: per,
                    });
                }
            }
        }
        // Per-query deltas vs legacy-full
        let base: HashMap<String, f64> = ab_results
            .iter()
            .find(|r| r.arm == "legacy-full")
            .map(|r| {
                r.per_query
                    .iter()
                    .map(|q| (q.id.clone(), q.ndcg_10))
                    .collect()
            })
            .unwrap_or_default();
        #[derive(Serialize)]
        struct Delta {
            arm: String,
            deltas: Vec<(String, f64)>,
        }
        let mut deltas_out = Vec::new();
        for r in &ab_results {
            if r.arm == "legacy-full" {
                continue;
            }
            let mut d: Vec<(String, f64)> = r
                .per_query
                .iter()
                .filter_map(|q| base.get(&q.id).map(|b| (q.id.clone(), q.ndcg_10 - b)))
                .collect();
            d.sort_by(|a, b| a.1.total_cmp(&b.1));
            deltas_out.push(Delta {
                arm: r.arm.clone(),
                deltas: d,
            });
            let worst: Vec<String> = deltas_out
                .last()
                .unwrap()
                .deltas
                .iter()
                .take(5)
                .map(|(id, v)| format!("{id}:{v:+.3}"))
                .collect();
            let best: Vec<String> = deltas_out
                .last()
                .unwrap()
                .deltas
                .iter()
                .rev()
                .take(3)
                .map(|(id, v)| format!("{id}:{v:+.3}"))
                .collect();
            println!(
                "delta vs legacy-full {} worst=[{}] best=[{}]",
                r.arm,
                worst.join(","),
                best.join(",")
            );
        }
        // Exact-fixture per-query deltas vs exact:legacy:full.
        let exact_base: HashMap<String, f64> = exact_results
            .iter()
            .find(|r| r.arm == "exact:legacy:full")
            .map(|r| {
                r.per_query
                    .iter()
                    .map(|q| (q.id.clone(), q.ndcg_10))
                    .collect()
            })
            .unwrap_or_default();
        let mut exact_deltas_out = Vec::new();
        for r in &exact_results {
            if r.arm == "exact:legacy:full" {
                continue;
            }
            let mut d: Vec<(String, f64)> = r
                .per_query
                .iter()
                .filter_map(|q| exact_base.get(&q.id).map(|b| (q.id.clone(), q.ndcg_10 - b)))
                .collect();
            d.sort_by(|a, b| a.1.total_cmp(&b.1));
            exact_deltas_out.push(Delta {
                arm: r.arm.clone(),
                deltas: d,
            });
        }
        let doc = serde_json::json!({"milestone":"M4M5-candle-ab","embedder":desc,"model_dense":models.embedder.id(),"model_colbert":models.encoder.id(),"queries":queries.len(),"queries_sha256":qsha,"exact_queries":exact_queries.len(),"exact_queries_sha256":exact_sha,"results":ab_results,"exact_results":exact_results,"deltas_vs_legacy_full":deltas_out,"exact_deltas_vs_exact_legacy_full":exact_deltas_out});
        write_report(&result_path(&root, out_path, "candle-ab-m4m5.json"), &doc);
        let shipped = ab_results
            .iter()
            .find(|r| r.arm == "legacy-full")
            .map_or(f64::NAN, |r| r.aggregate.ndcg_10);
        if !gates_met(&[("nDCG@10", shipped, gate)]) {
            std::process::exit(1);
        }
        return;
    }

    let mut results = Vec::with_capacity(queries.len());
    let mut agent_view = Vec::with_capacity(queries.len());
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
        let r = run_query_sparse(&stores, &embedder, &embedder, spec, &title_to_stem, sparse).await;
        results.push(r);
        let view =
            run_query_agent_view(&stores, &embedder, &embedder, spec, &title_to_stem, sparse).await;
        agent_view.push(view);
    }

    let hash_agg = agg(&results);
    print_table(&results, &hash_agg);
    let view_agg = agg(&agent_view);
    println!(
        "agent view (default page budget): R@5 {:.3}  R@10 {:.3}  MRR {:.3}  nDCG@10 {:.3}  pages under 10 results: {}\n",
        view_agg.recall_5,
        view_agg.recall_10,
        view_agg.mrr,
        view_agg.ndcg_10,
        agent_view.iter().filter(|r| r.returned < 10).count()
    );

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

    // M9 memory-behaviour suite (frozen temporal fixture).
    let temporal = suites::temporal(&suite_fixtures).await;
    println!("temporal (knowledge-update / abstention / temporal):");
    for r in &temporal.per_case {
        println!("  {:<5} {:<18} {}", r.id, r.category, r.passed);
    }
    println!(
        "  knowledge_update {:.3}  abstention {:.3}  temporal {:.3}\n",
        temporal.knowledge_update, temporal.abstention, temporal.temporal
    );

    // M10 lifecycle policy-core suite (frozen fixture; owner decision
    // 2026-12-11 §6 Q3/Q6: time-based forgetting OFF, no daemon wiring).
    let lifecycle = suites::lifecycle(&suite_fixtures).await;
    println!("lifecycle (forgetting selection / consolidation draft):");
    for r in &lifecycle.per_case {
        println!("  {:<14} {}", r.id, r.passed);
    }
    println!("  lifecycle {:.3}\n", lifecycle.lifecycle);

    // M11 portability suite (frozen fixture; extraction floors
    // pre-registered in fixtures/portability/expected.json).
    let portability = suites::portability(&suite_fixtures).await;
    println!("portability (markdown round-trip / extraction):");
    for r in &portability.per_case {
        println!("  {:<20} {}", r.id, r.passed);
    }
    println!(
        "  portability {:.3}  extraction P {:.3} R {:.3}\n",
        portability.portability, portability.extraction_precision, portability.extraction_recall
    );

    // M12 public publication suite (LongMemEval-ability-mapped, frozen).
    let public = suites::public(&suite_fixtures).await;
    println!("public (extraction / multi-session / temporal / knowledge-update / abstention):");
    for r in &public.per_case {
        println!(
            "  {:<6} {:<16} {:<11} d={} {} payload={}",
            r.id, r.ability, r.conflict, r.turn_distance, r.passed, r.payload_tokens
        );
    }
    println!(
        "  public {:.3}  mean_payload_tokens {:.1}\n",
        public.accuracy, public.mean_payload_tokens
    );
    for g in public
        .by_conflict
        .iter()
        .chain(&public.by_turn_distance)
        .chain(&public.by_ability)
    {
        println!(
            "  separation {:<16} cases={} acc={:.3} R@5={:.3} R@10={:.3} MRR={:.3} nDCG={:.3} payload={:.1}",
            g.key, g.cases, g.accuracy, g.recall_5, g.recall_10, g.mrr, g.ndcg_10,
            g.mean_payload_tokens
        );
    }
    println!();

    // M6 decision calibration (14 frozen probes or opt-in --live-decide) and
    // verification-triage benchmark suite (7 curated braind/lean4 cases).
    let decide = decide_suite::run(&suite_fixtures, live_decide).await;
    println!(
        "decide (mode={}, probes={}, triage={}):",
        decide.mode, decide.probe_requests, decide.triage_mode
    );
    println!(
        "  ab_format  xml {}/{} (conf {:.4}, {} tok)  json {}/{} (conf {:.4}, {} tok)",
        decide.ab_format.xml_passed,
        decide.ab_format.xml_total,
        decide.ab_format.xml_mean_conf,
        decide.ab_format.xml_input_tokens,
        decide.ab_format.json_passed,
        decide.ab_format.json_total,
        decide.ab_format.json_mean_conf,
        decide.ab_format.json_input_tokens,
    );
    for c in &decide.counterfactuals {
        println!(
            "  cf {:<14} {:<24} {:<7} {:<5} {}",
            c.pair, c.qid, c.kind, c.passed, c.detail
        );
    }
    for t in &decide.triage_cases {
        println!(
            "  triage {:<28} cov={:?} aeneas={:?} elision={:?} mand={:?} {}",
            t.id,
            t.coverage,
            t.aeneas_fit,
            t.check_elision_payoff,
            t.mandatory_obligations,
            t.passed
        );
    }
    println!(
        "  counterfactuals {}/{}  triage {}/{}  score {:.3} ({}/{})\n",
        decide.counterfactual_passed,
        decide.counterfactual_total,
        decide.triage_passed,
        decide.triage_total,
        decide.score,
        decide.total_passed,
        decide.total_checks,
    );

    let out = Output {
        timestamp: chrono::Utc::now().to_rfc3339(),
        aggregate: AggOutput {
            hash: hash_agg,
            agent_view: view_agg,
        },
        per_query: results,
        agent_view_per_query: agent_view,
        navigation,
        routing,
        temporal,
        lifecycle,
        portability,
        public,
        decide,
    };
    write_report(&result_path(&root, out_path, "latest.json"), &out);

    let mut checks = vec![
        ("nDCG@10", out.aggregate.hash.ndcg_10, gate),
        ("navigated", out.navigation.navigated, nav_gate),
        ("routed", out.routing.routed, route_gate),
        ("decide", out.decide.score, decide_gate),
    ];
    // M9 pre-registered acceptance: knowledge-update and abstention are
    // deterministic behaviours — 1.0 on the frozen fixture, no jitter.
    checks.extend(
        [
            ("knowledge_update", out.temporal.knowledge_update),
            ("abstention", out.temporal.abstention),
            ("temporal", out.temporal.temporal),
            ("lifecycle", out.lifecycle.lifecycle),
            ("portability", out.portability.portability),
            ("public", out.public.accuracy),
        ]
        .map(|(name, value)| (name, value, Some(1.0))),
    );
    if !gates_met(&checks) {
        std::process::exit(1);
    }
}

/// Report a usage error and exit.
fn refuse(message: &str) -> ! {
    eprintln!("brain-evals: {message}");
    std::process::exit(2);
}

/// Report every requested floor as `(name, value, floor)` and whether all of
/// them were met.
fn gates_met(checks: &[(&str, f64, Option<f64>)]) -> bool {
    let mut met = true;
    for &(name, value, floor) in checks {
        let Some(floor) = floor else { continue };
        // NaN (nothing was measured) must fail, so test the passing side.
        if value >= floor {
            println!("gate passed: {name} {value:.4} >= {floor:.4}");
        } else {
            eprintln!("GATE FAILED: {name} {value:.4} < {floor:.4}");
            met = false;
        }
    }
    met
}

/// The production encoders, loaded from the local model cache.
struct ProductionEncoders {
    embedder: Arc<dyn Embedder>,
    encoder: Arc<dyn LateInteractionEncoder>,
    desc: String,
}

#[cfg(feature = "candle-perf")]
async fn production_encoders() -> ProductionEncoders {
    let cache = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
        .join(".braind/models");
    let models = brain_embed::candle_embed::load(&cache, None)
        .await
        .expect("candle load (weights under ~/.braind/models)");
    let desc = format!(
        "candle: {} @ {} (dim {}) + ColBERT {} @ {}",
        models.embedder.id().model,
        models.embedder.id().revision,
        models.embedder.dim(),
        models.encoder.id().model,
        models.encoder.id().revision
    );
    ProductionEncoders {
        embedder: models.embedder,
        encoder: models.encoder,
        desc,
    }
}

#[cfg(not(feature = "candle-perf"))]
async fn production_encoders() -> ProductionEncoders {
    unreachable!("modes that load the production encoders are refused without candle-perf")
}

/// Where this run's result file goes: `--out`, else `evals/results/<name>`.
fn result_path(root: &Path, out: Option<PathBuf>, name: &str) -> PathBuf {
    out.unwrap_or_else(|| root.join("evals/results").join(name))
}

fn write_report(path: &Path, report: &impl Serialize) {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
    }
    let json = serde_json::to_string_pretty(report).expect("serialize");
    std::fs::write(path, json).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    println!("results written to {}", path.display());
}

/// Breadcrumb segments shared by >= 2 distinct records (by record
/// index), for pseudo-format 5 scoping. A segment repeated within one
/// record only is not shared.
fn shared_breadcrumb_segments(
    chunked: &[Vec<brain_core::chunk::Chunk>],
) -> std::collections::HashSet<String> {
    let mut owners: std::collections::HashMap<String, std::collections::HashSet<usize>> =
        std::collections::HashMap::new();
    for (idx, pieces) in chunked.iter().enumerate() {
        for piece in pieces {
            for seg in piece.breadcrumb.split('›').map(str::trim) {
                if !seg.is_empty() {
                    owners.entry(seg.to_string()).or_default().insert(idx);
                }
            }
        }
    }
    owners
        .into_iter()
        .filter(|(_, idxs)| idxs.len() >= 2)
        .map(|(seg, _)| seg)
        .collect()
}

/// Publish the eval corpus into a fresh v1 partition, replicating the write
/// path a daemon `learn` performs: chunk, embed (hash), f16-encode, publish.
async fn build_partition(
    dir: &std::path::Path,
    entries: Vec<corpus::CorpusEntry>,
    embedder: &HashEmbedder,
) -> (brain_store::Partition, brain_store::Knowledge) {
    build_partition_enc(dir, entries, embedder, embedder).await
}

async fn build_partition_enc(
    dir: &std::path::Path,
    entries: Vec<corpus::CorpusEntry>,
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
) -> (brain_store::Partition, brain_store::Knowledge) {
    build_partition_enc_fmt(dir, entries, embedder, encoder, None).await
}

async fn build_partition_enc_fmt(
    dir: &std::path::Path,
    entries: Vec<corpus::CorpusEntry>,
    embedder: &(dyn Embedder + Send + Sync),
    encoder: &(dyn LateInteractionEncoder + Send + Sync),
    embed_format: Option<i32>,
) -> (brain_store::Partition, brain_store::Knowledge) {
    use brain_core::chunk::{chunk_body, Chunk};
    use brain_store::knowledge::now_ts;
    use brain_store::{BrainName, ChunkRow, HostOrigin, Knowledge, Manifest, Partition, RecordRow};

    let manifest = Manifest {
        brain: BrainName::parse("eval").unwrap(),
        description: "eval corpus".into(),
        origin: HostOrigin::new("evals", "local").unwrap(),
        model: embedder.id().model.clone(),
        model_revision: embedder.id().revision.clone(),
        model_dim: embedder.dim(),
        pinned: false,
        default_window_days: None,
        created_at: chrono::Utc::now(),
    };
    let partition = Partition::create(&dir.join("eval"), &manifest).expect("create partition");
    let knowledge = Knowledge::open_or_create(&partition.lance_dir(), embedder.dim())
        .await
        .expect("open knowledge");

    // Pre-chunk every record, as a brain chunks it, so pseudo-format 5 can
    // compute, corpus-wide, which breadcrumb segments are shared by >= 2
    // distinct records.
    let chunked: Vec<Vec<Chunk>> = entries
        .iter()
        .map(|entry| chunk_body(&entry.record.body, entry.record.kind))
        .collect();
    let shared_segments: std::collections::HashSet<String> = if embed_format == Some(5) {
        let shared = shared_breadcrumb_segments(&chunked);
        let mut sorted: Vec<&String> = shared.iter().collect();
        sorted.sort();
        println!(
            "breadcrumb-scoped: dropping {} sibling-shared segments: {}",
            shared.len(),
            sorted
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(" | ")
        );
        shared
    } else {
        std::collections::HashSet::new()
    };

    for (entry, pieces) in entries.into_iter().zip(chunked) {
        let r = entry.record;
        let texts: Vec<String> = pieces
            .iter()
            .map(|c| match embed_format {
                // A/B-only pseudo-formats (never stamped on a real brain):
                // 3 = breadcrumb appended after text, 4 = breadcrumb only
                // when the chunk text lacks its terms, 5 = breadcrumb
                // scoped to record-distinctive segments.
                Some(3) => brain_embed::embed_text_append(&r.title, &c.breadcrumb, &c.text),
                Some(4) => brain_embed::embed_text_conditional(&r.title, &c.breadcrumb, &c.text),
                Some(5) => brain_embed::embed_text_scoped(
                    &r.title,
                    &c.breadcrumb,
                    &c.text,
                    &shared_segments,
                ),
                Some(f) => brain_embed::embed_text_for_format(f, &r.title, &c.breadcrumb, &c.text),
                None => brain_embed::embed_text_current(&r.title, &c.breadcrumb, &c.text),
            })
            .collect();
        // The production write path, so that the corpus is stored exactly
        // as a brain would store it. A chunk it could not embed would leave
        // the measured corpus short: that fails the run instead.
        let embedded = brain_embed::write::embed_texts(embedder, encoder, &texts).await;
        for (c, e) in pieces.iter().zip(&embedded) {
            if let Some(error) = e.dense_error.as_ref().or(e.colbert_error.as_ref()) {
                panic!("corpus record {:?} chunk {}: {error}", r.title, c.index);
            }
        }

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
            .zip(embedded)
            .map(|(c, e)| ChunkRow {
                version_id: version_id.clone(),
                entity_id: entity_id.clone(),
                chunk_index: c.index as i32,
                breadcrumb: c.breadcrumb,
                text: c.text,
                dense: e.dense,
                colbert: e.colbert,
                colbert_tokens: e.colbert_tokens,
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

#[cfg(test)]
mod tests {
    use super::shared_breadcrumb_segments;
    use brain_core::chunk::Chunk;

    fn chunk(breadcrumb: &str) -> Chunk {
        Chunk {
            index: 0,
            breadcrumb: breadcrumb.to_string(),
            text: String::new(),
        }
    }

    #[test]
    fn shared_segments_require_two_distinct_records() {
        // Repeated within one record is not shared; across two it is.
        let chunked = vec![
            vec![chunk("Mandate › Mandate"), chunk("Solo")],
            vec![chunk("Mandate")],
        ];
        let shared = shared_breadcrumb_segments(&chunked);
        assert!(shared.contains("Mandate"));
        assert!(!shared.contains("Solo"));
        assert!(shared_breadcrumb_segments(&[vec![chunk("A › A")]]).is_empty());
    }
}
