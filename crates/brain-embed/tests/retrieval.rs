//! Phase 2 exit tests: two-stage retrieval, envelopes/budget/paging,
//! expand views, dependency resolution, degraded fallback — and the
//! rerank-beats-dense eval shape (M2).

use brain_core::record::{Evidence, EvidenceType, Kind, Link, LinkRel, Origin, Record, RecordRef};
use brain_embed::hash_embed::HashEmbedder;
use brain_embed::retrieval::*;
use chrono::Utc;

fn record(brain: &str, kind: Kind, title: &str, body: &str, topics: &[&str]) -> Record {
    let mut r = Record::new(
        brain,
        kind,
        title,
        body,
        vec![Evidence {
            etype: EvidenceType::File,
            reference: "x@1".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }],
        0.9,
        Origin::default(),
        Utc::now(),
    );
    r.topics = topics.iter().map(|s| s.to_string()).collect();
    r.last_verified_at = Some(Utc::now());
    r
}

async fn index_of(records: Vec<(&str, Record)>) -> Index {
    let e = HashEmbedder::new(64);
    Index::build(
        records.into_iter().map(|(b, r)| (b.to_string(), r)),
        Some(&e as &dyn brain_embed::Embedder),
        Some(&e as &dyn brain_embed::LateInteractionEncoder),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn think_finds_the_relevant_record_with_attribution() {
    let idx = index_of(vec![
        (
            "perf",
            record(
                "perf",
                Kind::Insight,
                "tokio mpsc beats crossbeam",
                "benchmarked fan-in with tokio mpsc channels at 1.4x crossbeam throughput",
                &["rust/async/channels"],
            ),
        ),
        (
            "perf",
            record(
                "perf",
                Kind::Fact,
                "lancedb uses mmap",
                "lance datasets are mmap backed columnar storage on disk",
                &["db/lancedb"],
            ),
        ),
        (
            "build-test",
            record(
                "build-test",
                Kind::Procedure,
                "run benches",
                "cargo bench --bench fanin runs the channel benchmarks",
                &["rust/async/channels"],
            ),
        ),
    ])
    .await;
    let e = HashEmbedder::new(64);
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "which channel implementation for fan-in throughput?".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!resp.results.is_empty());
    assert_eq!(resp.results[0].brain, "perf");
    assert!(resp.results[0].title.contains("mpsc"));
    assert!(!resp.degraded);
    // Coverage reports every attached brain (§5.5 leads).
    assert!(resp.coverage.contains_key("build-test"));
    // Topic-neighbor lead connects the two channel records.
    assert!(resp.results[0]
        .leads
        .iter()
        .any(|l| l.kind == "topic-neighbor"));
}

#[tokio::test]
async fn focus_report_signals_leading_trailing_absent() {
    let idx = index_of(vec![
        (
            "plan",
            record(
                "plan",
                Kind::Procedure,
                "phase 2 context pack",
                "phase context pack: files to touch, build instructions, done criteria",
                &["toolbox/plan"],
            ),
        ),
        (
            "perf",
            record(
                "perf",
                Kind::Insight,
                "tokio mpsc beats crossbeam",
                "benchmarked fan-in with tokio mpsc channels at 1.4x crossbeam throughput",
                &["rust/async/channels"],
            ),
        ),
    ])
    .await;
    let e = HashEmbedder::new(64);

    // In-pack query: the focus brain leads, margin non-negative.
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "context pack files to touch build instructions".into(),
            focus_brain: Some("plan".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let f = resp
        .focus
        .expect("focus report present when focus_brain is set");
    assert_eq!((f.brain.as_str(), f.signal), ("plan", "leading"));
    assert!(f.margin.unwrap() >= 0.0);

    // Off-pack query: another brain answers better — trailing, negative margin.
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "benchmarked crossbeam throughput 1.4x".into(),
            focus_brain: Some("plan".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let f = resp.focus.unwrap();
    assert_eq!(f.signal, "trailing");
    assert!(f.margin.unwrap() < 0.0);
    assert_eq!(f.best_other.as_deref(), Some("perf"));

    // A focus brain that contributed no candidates at all (attached but
    // empty, or everything filtered out): absent, score None.
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "benchmarked crossbeam throughput".into(),
            focus_brain: Some("empty-plan".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let f = resp.focus.unwrap();
    assert_eq!(f.signal, "absent");
    assert!(f.score.is_none());

    // No focus arg → no report at all.
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "anything".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(resp.focus.is_none());
}

#[tokio::test]
async fn budget_truncates_explicitly_and_pages_stably() {
    let mut records = Vec::new();
    for i in 0..30 {
        records.push((
            "kb",
            record(
                "kb",
                Kind::Fact,
                &format!("fact {i} about channels"),
                &format!("channels detail number {i} with plenty of words to spend budget on"),
                &[],
            ),
        ));
    }
    let idx = index_of(records).await;
    let e = HashEmbedder::new(64);
    let args = ThinkArgs {
        query: "channels detail".into(),
        n: Some(25),
        budget_tokens: Some(200),
        ..Default::default()
    };
    let page1 = think(&idx, &e, &e, &args).await.unwrap();
    assert!(page1.truncated, "budget must truncate");
    assert!(page1.results.len() < 25);
    let next = page1.next_offset.expect("cursor for the next page");

    let page2 = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            offset: next,
            ..args.clone()
        },
    )
    .await
    .unwrap();
    assert!(!page2.results.is_empty());
    // No overlap between pages: stable ranking + offset paging.
    let ids1: Vec<_> = page1.results.iter().map(|r| r.record.clone()).collect();
    assert!(page2.results.iter().all(|r| !ids1.contains(&r.record)));
}

#[tokio::test]
async fn source_records_chunk_and_flag_raw_with_breadcrumbs() {
    let long_doc = format!(
        "# Qwen3 report\n\nIntro paragraph.\n\n## 4 Evaluation\n\n{}\n\n### 4.2 Long-context\n\nThe long-context finding: retrieval quality holds at 8k tokens.\n",
        "Benchmark sentences fill this section with details. ".repeat(40)
    );
    let idx = index_of(vec![(
        "papers",
        record(
            "papers",
            Kind::Source,
            "qwen3 tech report",
            &long_doc,
            &["ml/embeddings"],
        ),
    )])
    .await;
    let e = HashEmbedder::new(64);
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "long-context retrieval finding 8k tokens".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let top = &resp.results[0];
    assert!(top.raw, "source kind must be flagged raw");
    assert!(
        top.breadcrumb.contains("Qwen3 report"),
        "breadcrumb: {}",
        top.breadcrumb
    );
    // The envelope is the matched chunk, not the whole document.
    assert!(top.excerpt.len() < long_doc.len() / 2);

    // Expand: outline shows sections; neighbors return adjacent chunks.
    let rid = idx.records.keys().next().copied().unwrap();
    match expand_outline(&idx, rid) {
        ExpandView::Outline(o) => assert!(o.len() >= 2, "outline: {o:?}"),
        _ => panic!(),
    }
    match expand_neighbors(&idx, rid, top.chunk_index, 1) {
        ExpandView::Chunks(w) => {
            assert!(!w.chunks.is_empty() && w.chunks.len() <= 3);
            assert_eq!(w.chunks_shown, w.chunks.len());
            // This document has more chunks than a ±1 neighbor window shows,
            // so the remainder cue must fire (§5.6: nothing silently dropped).
            assert!(w.chunks_total > w.chunks_shown);
            assert!(w.more);
            assert!(
                !w.omitted.is_empty(),
                "omitted breadcrumbs name the widen targets"
            );
        }
        _ => panic!(),
    }
}

#[tokio::test]
async fn dependency_expand_resolves_or_names_the_brain() {
    let config = record(
        "perfetto",
        Kind::Fact,
        "track_event config",
        "the track_event data source populates slice tables",
        &["tracing/perfetto"],
    );
    let mut recipe = record(
        "tracing",
        Kind::Procedure,
        "PerfettoSQL slice query",
        "SELECT sum(dur) FROM slice GROUP BY track_id",
        &["tracing/perfetto"],
    );
    recipe.evidence.push(Evidence {
        etype: EvidenceType::Command,
        reference: "trace_processor".into(),
        note: None,
        expect: None,
        interactive_ok: false,
    });
    recipe.links.push(Link {
        rel: LinkRel::Requires,
        to: RecordRef {
            brain: "perfetto".into(),
            record: config.id,
        },
        note: Some("config that produces the tables".into()),
    });
    // A second link into a brain that is NOT attached.
    let foreign_id = brain_core::record::RecordId::new();
    let foreign_ref = format!("unattached-brain:{foreign_id}");
    recipe.links.push(Link {
        rel: LinkRel::SeeAlso,
        to: RecordRef {
            brain: "unattached-brain".into(),
            record: foreign_id,
        },
        note: None,
    });

    let idx = index_of(vec![
        ("perfetto", config.clone()),
        ("tracing", recipe.clone()),
    ])
    .await;
    match expand_dependencies(&idx, recipe.id) {
        ExpandView::Dependencies {
            resolved,
            unresolved,
        } => {
            assert_eq!(resolved.len(), 1);
            assert_eq!(resolved[0].title, "track_event config");
            // Full ref, not just the brain: the prefix is the §8.5 expansion
            // signal and the ref stays directly expandable.
            assert_eq!(unresolved, vec![foreign_ref.clone()]);
        }
        _ => panic!(),
    }

    // The unresolved edge also surfaces as a lead carrying the ref (§8.5).
    let e = HashEmbedder::new(64);
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "slice duration query".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let top = &resp.results[0];
    assert!(top
        .leads
        .iter()
        .any(|l| l.kind == "link-unresolved" && l.target == foreign_ref));
}

#[tokio::test]
async fn within_scopes_and_filters_apply() {
    let idx = index_of(vec![
        (
            "kb",
            record(
                "kb",
                Kind::Fact,
                "channels fact",
                "tokio channels fact body",
                &["rust/async/channels"],
            ),
        ),
        (
            "kb",
            record(
                "kb",
                Kind::Fact,
                "lance fact",
                "lance storage fact body",
                &["db/lancedb"],
            ),
        ),
    ])
    .await;
    let e = HashEmbedder::new(64);
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "fact body".into(),
            within_topic: Some("rust/async".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(resp.results.len(), 1);
    assert!(resp.results[0].title.contains("channels"));
}

#[tokio::test]
async fn degraded_fallback_serves_marked_results() {
    let idx = index_of(vec![(
        "kb",
        record(
            "kb",
            Kind::Fact,
            "mmap fact",
            "lance datasets are mmap backed",
            &[],
        ),
    )])
    .await;
    let resp = think_or_degraded(
        &idx,
        None,
        None,
        &ThinkArgs {
            query: "mmap lance".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(resp.degraded);
    assert_eq!(resp.results.len(), 1);
}

/// M2 eval shape: a case where dense retrieval ties but late interaction
/// separates — token-level "1.4x" must rank the benchmark result above a
/// generic mention. (The checked-in eval set grows from here.)
#[tokio::test]
async fn rerank_separates_token_level_matches() {
    let idx = index_of(vec![
        (
            "perf",
            record(
                "perf",
                Kind::Metric,
                "fanin bench result",
                "mpsc 1.4x crossbeam fan-in benchmark measured throughput result",
                &[],
            ),
        ),
        (
            "perf",
            record(
                "perf",
                Kind::Fact,
                "channel overview",
                "mpsc crossbeam fan-in benchmark discussion overview general notes",
                &[],
            ),
        ),
    ])
    .await;
    let e = HashEmbedder::new(64);
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "1.4x measured throughput result".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(resp.results[0].title, "fanin bench result");
    assert!(resp.results[0].score > resp.results[1].score);
}

/// Regression (in8-proving friction, gap 4): leads used to ride the envelope
/// for free, so a heavily-referenced record's backlinks/neighbors blew past
/// `budget_tokens`. Backlinks are now capped, and every lead is charged.
#[tokio::test]
async fn leads_are_capped_and_charged_against_budget() {
    use brain_core::chunk::est_tokens;

    let body = "channels detail body matching the query text here";
    let hub = record(
        "kb",
        Kind::Fact,
        "hub channels record for backlink cap",
        body,
        &["shared/topic"],
    );
    let hub_id = hub.id;
    let mut recs = vec![hub];
    for i in 0..20 {
        // Long titles ⇒ each lead's note (the neighbour's title) is costly.
        let mut r = record(
            "kb",
            Kind::Fact,
            &format!("spoke record with a deliberately long descriptive title number {i}"),
            body,
            &["shared/topic"],
        );
        r.links.push(Link {
            rel: LinkRel::SeeAlso,
            to: RecordRef {
                brain: "kb".into(),
                record: hub_id,
            },
            note: None,
        });
        recs.push(r);
    }
    let idx = index_of(recs.iter().map(|r| ("kb", r.clone())).collect()).await;
    let e = HashEmbedder::new(64);

    // Backlink cap: the hub has 20 inbound links but emits at most MAX_BACKLINKS.
    let resp = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "hub channels record for backlink cap".into(),
            n: Some(5),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let hub_env = resp
        .results
        .iter()
        .find(|r| r.record.ends_with(&hub_id.to_string()))
        .expect("hub in results");
    let backlinks = hub_env
        .leads
        .iter()
        .filter(|l| l.kind == "backlink")
        .count();
    assert_eq!(
        backlinks, MAX_BACKLINKS,
        "20 inbound links must cap at the max, got {backlinks}"
    );

    // Budget charge: under a tight budget the returned set respects the budget
    // once leads are counted — only true because leads are now charged. Bodies
    // are tiny; the leads are what would overshoot.
    let tight = think(
        &idx,
        &e,
        &e,
        &ThinkArgs {
            query: "channels detail body matching query text".into(),
            n: Some(50),
            budget_tokens: Some(300),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        tight.truncated,
        "lead-heavy results must exhaust a tight budget"
    );
    let charged = |env: &Envelope| {
        est_tokens(&env.excerpt) + 60 + env.leads.iter().map(lead_cost).sum::<usize>()
    };
    let total: usize = tight.results.iter().map(charged).sum();
    let first = tight.results.first().map(charged).unwrap_or(0);
    // §5.6: the first result always returns even if oversized; everything
    // after it must fit the budget. Charging leads is what makes this hold.
    assert!(
        total - first <= 300,
        "budget respected beyond the first result: total={total} first={first}"
    );
}

#[test]
fn utility_ewma_moves_as_designed() {
    let u = utility_update(0.0, "used", 0.3);
    assert!((u - 0.3).abs() < 1e-6);
    let u2 = utility_update(u, "misleading", 0.3);
    assert!(u2 < u);
    let u3 = utility_update(0.8, "stale", 0.3);
    assert!(u3 < 0.8 && u3 > 0.25);
}
