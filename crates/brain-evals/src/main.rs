//! brain-evals: scored retrieval eval harness (PLAN 2.10).
//!
//! Run from workspace root: `cargo run -p brain-evals [-- --gate <f64>]`

mod ablation;
mod corpus;
mod decide_suite;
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

use crate::eval::{agg, run_query_sparse, AggMetrics, QueryResult, QuerySpec};

#[derive(Serialize)]
struct Output {
    timestamp: String,
    aggregate: AggOutput,
    per_query: Vec<QueryResult>,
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

    if candle_exact && !candle_ab {
        eprintln!("brain-evals: --candle-exact requires --candle-ab");
        std::process::exit(2);
    }
    if fixtures && live_decide {
        eprintln!(
            "brain-evals: --fixtures cannot be combined with --live-decide (fixture mode is strictly offline)"
        );
        std::process::exit(2);
    }
    if (decide_gate.is_some() || live_decide) && (ablate || candle_ab || candle_exact_probe) {
        eprintln!(
            "brain-evals: --decide-gate and --live-decide cannot be combined with --ablate, --candle-ab, or --candle-exact-probe"
        );
        std::process::exit(2);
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

    if ablate {
        // M7 ablation mode: identical fixtures, arms differ only in blend.
        let tmp = tempfile::tempdir().expect("tempdir");
        let (partition, knowledge, results, embedder_desc, fname) = if candle {
            #[cfg(feature = "candle-perf")]
            {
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
                let (p, k) = build_partition_enc(
                    tmp.path(),
                    entries,
                    models.embedder.as_ref(),
                    models.encoder.as_ref(),
                )
                .await;
                let stores = [AttachedBrain {
                    brain: brain_store::BrainName::parse("eval").unwrap(),
                    canonical: brain_store::BrainName::parse("eval").unwrap(),
                    partition: &p,
                    knowledge: &k,
                    window_floor: None,
                }];
                let r = ablation::run_arms(
                    &stores,
                    models.embedder.as_ref(),
                    models.encoder.as_ref(),
                    &queries,
                    &title_to_stem,
                    &ablation::shortlist(),
                )
                .await;
                (p, k, r, desc, "ablation-candle.json")
            }
            #[cfg(not(feature = "candle-perf"))]
            {
                eprintln!("brain-evals: --ablate --candle needs --features candle-perf");
                std::process::exit(2);
            }
        } else {
            let (p, k) = build_partition(tmp.path(), entries, &embedder).await;
            let stores = [AttachedBrain {
                brain: brain_store::BrainName::parse("eval").unwrap(),
                canonical: brain_store::BrainName::parse("eval").unwrap(),
                partition: &p,
                knowledge: &k,
                window_floor: None,
            }];
            let mut arm_set = ablation::arms();
            arm_set.extend(ablation::grid());
            let r = ablation::run_arms(
                &stores,
                &embedder,
                &embedder,
                &queries,
                &title_to_stem,
                &arm_set,
            )
            .await;
            (p, k, r, "HashEmbedder(dim=64)".to_string(), "ablation.json")
        };
        println!(
            "ablation ({embedder_desc}): {} records",
            knowledge.record_count().await.expect("count")
        );
        println!(
            "{:<24} {:>6} {:>6} {:>8} {:>8} {:>8} {:>8}",
            "arm", "top_k", "w_max", "R@5", "R@10", "MRR", "nDCG"
        );
        for r in &results {
            println!(
                "{:<24} {:>6} {:>6.2} {:>8.3} {:>8.3} {:>8.3} {:>8.3}  worst_vs_full={}",
                r.arm,
                r.top_k,
                r.w_maxsim,
                r.aggregate.recall_5,
                r.aggregate.recall_10,
                r.aggregate.mrr,
                r.aggregate.ndcg_10,
                r.worst_vs_full.join(",")
            );
        }
        let out_dir = root.join("evals/results");
        std::fs::create_dir_all(&out_dir).expect("create evals/results");
        let doc = serde_json::json!({"milestone":"M7","embedder":embedder_desc,"queries":queries.len(),"results":results});
        std::fs::write(
            out_dir.join(fname),
            serde_json::to_string_pretty(&doc).unwrap(),
        )
        .expect("write ablation");
        println!("ablation written to evals/results/{fname}");
        let _ = partition;
        return;
    }

    if candle_exact_probe {
        // M5 fixture-construction probe: DENSE arms only (no sparse leg
        // is run), used to measure dense headroom before the fixture is
        // frozen and any sparse threshold is re-registered.
        #[cfg(not(feature = "candle-perf"))]
        {
            eprintln!("brain-evals: --candle-exact-probe needs --features candle-perf");
            std::process::exit(2);
        }
        #[cfg(feature = "candle-perf")]
        {
            if !fixtures {
                eprintln!("brain-evals: --candle-exact-probe requires --fixtures");
                std::process::exit(2);
            }
            if sparse {
                eprintln!("brain-evals: --candle-exact-probe is dense-only; --sparse is refused");
                std::process::exit(2);
            }
            use sha2::Digest;
            let cache = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
                .join(".braind/models");
            let models = brain_embed::candle_embed::load(&cache, None)
                .await
                .expect("candle load (weights under ~/.braind/models)");
            println!(
                "exact-probe embedder: candle: {} @ {} (dim {}) + ColBERT {} @ {}",
                models.embedder.id().model,
                models.embedder.id().revision,
                models.embedder.dim(),
                models.encoder.id().model,
                models.encoder.id().revision
            );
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
            for (aname, blend) in [
                ("dense-only", brain_search::BlendConfig::dense_only()),
                ("full", brain_search::BlendConfig::full(false)),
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
            return;
        }
    }

    if candle_ab {
        #[cfg(not(feature = "candle-perf"))]
        {
            eprintln!("brain-evals: --candle-ab needs --features candle-perf");
            std::process::exit(2);
        }
        #[cfg(feature = "candle-perf")]
        {
            use brain_search::BlendConfig;
            use sha2::Digest;
            if candle_exact && !fixtures {
                eprintln!("brain-evals: --candle-exact requires --fixtures");
                std::process::exit(2);
            }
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
                    .map(|r| QueryResult {
                        id: r.id.clone(),
                        query: r.query.clone(),
                        recall_5: r.recall_5,
                        recall_10: r.recall_10,
                        mrr: r.mrr,
                        ndcg_10: r.ndcg_10,
                    })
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
                if !fixtures {
                    eprintln!("brain-evals: --candle-exact requires --fixtures");
                    std::process::exit(2);
                }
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
            let tiebreak = {
                let mut c = BlendConfig::full(true);
                c.w_sparse = 0.03;
                let scale = 0.97 / (c.w_maxsim + c.w_confidence + c.w_recency + c.w_utility);
                c.w_maxsim *= scale;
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
                        ("legacy-full".into(), false, BlendConfig::full(false)),
                        ("legacy-full+sparse".into(), true, BlendConfig::full(true)),
                        ("legacy-full+sparse-tiebreak".into(), true, tiebreak),
                    ]
                } else {
                    vec![
                        (format!("{fmt_label}-full"), false, BlendConfig::full(false)),
                        (
                            format!("{fmt_label}-full+sparse"),
                            true,
                            BlendConfig::full(true),
                        ),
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
                        (
                            format!("exact:{fmt_label}:full"),
                            false,
                            BlendConfig::full(false),
                        ),
                        (
                            format!("exact:{fmt_label}:full+sparse"),
                            true,
                            BlendConfig::full(true),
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
                            aggregate.recall_5,
                            aggregate.recall_10,
                            aggregate.mrr,
                            aggregate.ndcg_10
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
            let out_dir = root.join("evals/results");
            std::fs::create_dir_all(&out_dir).expect("create evals/results");
            let doc = serde_json::json!({"milestone":"M4M5-candle-ab","embedder":desc,"model_dense":models.embedder.id(),"model_colbert":models.encoder.id(),"queries":queries.len(),"queries_sha256":qsha,"exact_queries":exact_queries.len(),"exact_queries_sha256":exact_sha,"results":ab_results,"exact_results":exact_results,"deltas_vs_legacy_full":deltas_out,"exact_deltas_vs_exact_legacy_full":exact_deltas_out});
            std::fs::write(
                out_dir.join("candle-ab-m4m5.json"),
                serde_json::to_string_pretty(&doc).unwrap(),
            )
            .expect("write candle-ab");
            println!("candle-ab written to evals/results/candle-ab-m4m5.json");
            return;
        }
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
        let r = run_query_sparse(&stores, &embedder, &embedder, spec, &title_to_stem, sparse).await;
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

    // Write evals/results/latest.json.
    let out_dir = root.join("evals/results");
    std::fs::create_dir_all(&out_dir).expect("create evals/results");
    let out = Output {
        timestamp: chrono::Utc::now().to_rfc3339(),
        aggregate: AggOutput { hash: hash_agg },
        per_query: results,
        navigation,
        routing,
        temporal,
        lifecycle,
        portability,
        public,
        decide,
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
        ("decide", out.decide.score, decide_gate),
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
    // M9 pre-registered acceptance: knowledge-update and abstention are
    // deterministic behaviours — 1.0 on the frozen fixture, no jitter.
    for (name, value) in [
        ("knowledge_update", out.temporal.knowledge_update),
        ("abstention", out.temporal.abstention),
        ("temporal", out.temporal.temporal),
        ("lifecycle", out.lifecycle.lifecycle),
        ("portability", out.portability.portability),
        ("public", out.public.accuracy),
    ] {
        if value >= 1.0 {
            println!("gate passed: {name} {value:.4} >= 1.0000");
        } else {
            eprintln!("GATE FAILED: {name} {value:.4} < 1.0000");
            failed = true;
        }
    }
    if failed {
        std::process::exit(1);
    }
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
    use brain_core::chunk::{chunk, est_tokens, Chunk, ContentType, DEFAULT_MAX_TOKENS};
    use brain_core::record::Kind;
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

    // Pre-chunk every record so pseudo-format 5 can compute, corpus-wide,
    // which breadcrumb segments are shared by >= 2 distinct records.
    let chunked: Vec<Vec<Chunk>> = entries
        .iter()
        .map(|entry| {
            let r = &entry.record;
            if r.kind == Kind::Source || est_tokens(&r.body) > DEFAULT_MAX_TOKENS {
                chunk(&r.body, ContentType::Markdown, DEFAULT_MAX_TOKENS)
            } else {
                vec![Chunk {
                    index: 0,
                    breadcrumb: String::new(),
                    text: r.body.clone(),
                }]
            }
        })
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
        let dense = embedder.embed_docs(&texts).await.expect("embed");
        let mats = encoder.encode_docs(&texts).await.expect("encode");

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
