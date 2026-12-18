//! M1 re-check contract: think pages priced by the corrected
//! heuristic (`TokenCounter`) must not drift unboundedly from the
//! external real tokenizer the candle path loads — BAAI/bge-m3
//! XLM-R, pinned revision 5617a9f… (same file `token-audit` counts
//! with, SHA-256 asserted below). Covers routing + navigation
//! fixture prose, and an adversarial CJK chunk + JSON row + JSON
//! view page, with realistic envelope fields (ULID pointers, real
//! titles/topics/breadcrumb, full follow views, leads).
//!
//! Measured state (2026-12-18, this host): the normative M1 bound
//! `real <= budget + ENVELOPE_OVERHEAD_TOKENS` does NOT hold at
//! overhead=140 — serialised envelopes recount above charged cost
//! per envelope (see `REAL_STRUCTURAL_SLACK_PER_ENVELOPE`). This
//! test pins that measured drift and fails if it grows; closing
//! the normative bound requires recalibrating
//! `ENVELOPE_OVERHEAD_TOKENS` (or an owner spec amendment to
//! docs/IMPROVEMENT-MILESTONES.md M1 contract) — recorded in
//! evals/results/M1-EVIDENCE.md, not asserted away here.
//!
//! Ignored by default: it needs the pinned `tokenizer.json` in the
//! local HF cache (`~/.braind/models` or `~/.cache/huggingface`),
//! or `BRAIN_EVALS_BGE_M3_TOKENIZER` pointing at it. Run:
//! `cargo test -p brain-evals --test real_tokenizer_contract -- --ignored`

use std::path::PathBuf;

use brain_core::{BrainName, Pointer};
use brain_search::envelope::{Envelope, Follow, Lead, Payload, ThinkResponse};
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

const PINNED_SNAPSHOT: &str = "5617a9f61b028005a4858fdac845db406aefb181";
const PINNED_TOKENIZER_SHA256: &str =
    "21106b6d7dab2952c1d496fb21d5dc9db75c28ed361a05f5020bbba27810dd08";

fn tokenizer_path() -> PathBuf {
    if let Ok(p) = std::env::var("BRAIN_EVALS_BGE_M3_TOKENIZER") {
        return PathBuf::from(p);
    }
    if let Ok(p) = std::env::var("TOKEN_AUDIT_PRIMARY") {
        return PathBuf::from(p);
    }
    let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    for base in [
        home.join(".braind/models/models--BAAI--bge-m3/snapshots"),
        home.join(".cache/huggingface/hub/models--BAAI--bge-m3/snapshots"),
    ] {
        let p = base.join(PINNED_SNAPSHOT).join("tokenizer.json");
        if p.exists() {
            return p;
        }
    }
    panic!(
        "pinned bge-m3 tokenizer.json (snapshot {PINNED_SNAPSHOT}) not found; \
         set BRAIN_EVALS_BGE_M3_TOKENIZER"
    );
}

fn load_tokenizer() -> Tokenizer {
    let path = tokenizer_path();
    let bytes = std::fs::read(&path).expect("read pinned tokenizer.json");
    let sha = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(
        sha,
        PINNED_TOKENIZER_SHA256,
        "tokenizer.json at {} is not the pinned bge-m3 file",
        path.display()
    );
    Tokenizer::from_file(&path).expect("load pinned bge-m3 tokenizer")
}

fn real_count(tok: &Tokenizer, text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    tok.encode_batch(vec![text.to_string()], false)
        .expect("encode serialised page")
        .first()
        .map_or(0, |e| e.get_ids().len())
}

const ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn chunk_env(excerpt: String, idx: usize, leads: usize) -> Envelope {
    let b = BrainName::parse("plan/foo").unwrap();
    let ptr = format!("plan/foo:{ULID}#{idx}");
    let mut e = Envelope {
        pointer: Pointer::parse(&ptr).unwrap(),
        brain: b.clone(),
        answered_by: "semantic",
        score: 0.5,
        cost: 0,
        excerpt,
        follow: Follow {
            pointer: Pointer::parse(&format!("plan/foo:{ULID}")).unwrap(),
            views: vec![
                "record", "context", "section", "outline", "evidence", "chain",
            ],
        },
        leads: (0..leads)
            .map(|i| Lead {
                kind: "see_also",
                target: format!("plan/foo:{ULID}"),
                note: format!("related record number {i} with a bounded prose note"),
            })
            .collect(),
        payload: Payload::Chunk {
            record: Pointer::parse(&format!("plan/foo:{ULID}")).unwrap(),
            title: "sqlite for the exact state".into(),
            kind: "fact".into(),
            topics: vec!["braind/storage".into()],
            confidence: 0.7,
            stale: false,
            raw: false,
            needs_evidence: false,
            breadcrumb: "4 Evaluation › 4.2 Long-context".into(),
            chunk_index: idx,
        },
    };
    e.cost = e.compute_cost();
    e
}

fn row_env() -> Envelope {
    let b = BrainName::parse("plan/foo").unwrap();
    let mut e = Envelope {
        pointer: Pointer::item(b.clone(), 7),
        brain: b.clone(),
        answered_by: "semantic",
        score: 0.4,
        cost: 0,
        excerpt: "adopt lance for vectors".into(),
        follow: Follow {
            pointer: Pointer::parse("plan/foo:items:7").unwrap(),
            views: vec!["row"],
        },
        leads: vec![],
        payload: Payload::Row {
            collection: "items".into(),
            key: "7".into(),
            title: "task".into(),
            row: serde_json::json!({"id": 7, "status": "open", "note": "向".repeat(120)}),
            projection_stale: Some(false),
        },
    };
    e.cost = e.compute_cost();
    e
}

fn view_env() -> Envelope {
    let b = BrainName::parse("plan/foo").unwrap();
    let mut e = Envelope {
        pointer: Pointer::parse(&format!("plan/foo:{ULID}")).unwrap(),
        brain: b,
        answered_by: "semantic",
        score: 0.3,
        cost: 0,
        excerpt: "ledger of plan/foo".into(),
        follow: Follow {
            pointer: Pointer::parse(&format!("plan/foo:{ULID}")).unwrap(),
            views: vec!["result", "record"],
        },
        leads: vec![],
        payload: Payload::View {
            record: Pointer::parse(&format!("plan/foo:{ULID}")).unwrap(),
            title: "ledger of plan/foo".into(),
            topics: vec![],
            query: None,
            query_ref: "qref0123456789abcdef".into(),
            result: Some(brain_store::QueryResult {
                columns: vec!["id".into(), "title".into(), "status".into()],
                rows: vec![vec![
                    serde_json::json!(1),
                    serde_json::json!("implement the exporter"),
                    serde_json::json!("open"),
                ]],
                truncated: false,
            }),
            clipped: false,
            error: None,
        },
    };
    e.cost = e.compute_cost();
    e
}

fn page(envs: Vec<Envelope>) -> ThinkResponse {
    let mut coverage = std::collections::BTreeMap::new();
    coverage.insert(BrainName::parse("plan/foo").unwrap(), 0.5f32);
    ThinkResponse {
        results: envs,
        truncated: false,
        next_offset: None,
        coverage,
        channels: Default::default(),
        focus: None,
        as_of: None,
        abstention: None,
    }
}

/// Measured per-envelope real-vs-charged drift bound (see module
/// docs). Pinned from the measurements printed by this test
/// (2026-12-18: routing +181/env, navigation +217 on its single
/// envelope including the page wrapper, cjk+json +100/env); a
/// larger drift fails.
const REAL_STRUCTURAL_SLACK_PER_ENVELOPE: usize = 185;
const REAL_PAGE_WRAPPER_SLACK: usize = 40;

fn charged(resp: &ThinkResponse) -> usize {
    resp.results.iter().map(|e| e.cost).sum()
}

fn bound(resp: &ThinkResponse) -> usize {
    charged(resp)
        + REAL_STRUCTURAL_SLACK_PER_ENVELOPE * resp.results.len()
        + REAL_PAGE_WRAPPER_SLACK
}

/// Corrected pricing must keep the real page within the measured
/// bound; legacy pricing (`BRAIND_TOKEN_ACCOUNTING=legacy`, real
/// `compute_cost` in that mode) must exceed the same bound — the
/// discrimination is symmetric (same bound, both modes).
fn assert_page(
    tok: &Tokenizer,
    build: &dyn Fn() -> ThinkResponse,
    label: &str,
    legacy_fails: bool,
) {
    // SAFETY (edition 2021 test binary, single test): mode env is
    // process-global; this is the only test in the binary.
    std::env::remove_var("BRAIND_TOKEN_ACCOUNTING");
    let corrected = build();
    let corrected_real = real_count(tok, &serde_json::to_string(&corrected).unwrap());
    eprintln!(
        "{label}: corrected real={corrected_real} charged={} bound={}",
        charged(&corrected),
        bound(&corrected)
    );
    assert!(
        corrected_real <= bound(&corrected),
        "{label}: corrected real {corrected_real} exceeds measured bound {}",
        bound(&corrected)
    );
    std::env::set_var("BRAIND_TOKEN_ACCOUNTING", "legacy");
    let legacy = build();
    let legacy_bound = bound(&legacy);
    std::env::remove_var("BRAIND_TOKEN_ACCOUNTING");
    let legacy_real = real_count(tok, &serde_json::to_string(&legacy).unwrap());
    eprintln!(
        "{label}: legacy real={legacy_real} charged={} bound={legacy_bound}",
        charged(&legacy)
    );
    if legacy_fails {
        assert!(
            legacy_real > legacy_bound,
            "{label}: legacy real {legacy_real} within corrected bound {legacy_bound}; \
             test no longer discriminates accounting modes"
        );
    } else {
        // Plain prose: legacy est is near the real count, so legacy
        // need not fail the bound — the discrimination there is
        // only that legacy charges strictly less for the same page.
        assert!(
            charged(&legacy) < charged(&corrected),
            "{label}: legacy charged {} !< corrected {}",
            charged(&legacy),
            charged(&corrected)
        );
    }
}

#[test]
#[ignore = "needs pinned bge-m3 tokenizer.json in the local HF cache"]
fn real_tokenizer_recounts_routing_navigation_and_cjk_json_pages() {
    let tok = load_tokenizer();
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");

    let routing: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures.join("routing/corpus.json")).unwrap(),
    )
    .unwrap();
    let bodies: Vec<String> = routing["records"]
        .as_array()
        .unwrap()
        .iter()
        .take(4)
        .map(|r| r["body"].as_str().unwrap().to_string())
        .collect();
    assert_page(
        &tok,
        &|| {
            page(
                bodies
                    .iter()
                    .enumerate()
                    .map(|(i, body)| chunk_env(body.clone(), i, 1))
                    .collect(),
            )
        },
        "routing",
        true,
    );

    let book = std::fs::read_to_string(fixtures.join("navigation/book.md")).unwrap();
    let prose: String = book.chars().skip(200).take(1200).collect();
    assert_page(
        &tok,
        &|| page(vec![chunk_env(prose.clone(), 0, 1)]),
        "navigation",
        false,
    );

    // Adversarial CJK chunk + JSON row + JSON view page.
    let cjk = "向量检索系统必须在查询时返回最相关的文档片段，而不是仅仅依赖关键词匹配。".repeat(6);
    assert_page(
        &tok,
        &|| page(vec![chunk_env(cjk.clone(), 0, 1), row_env(), view_env()]),
        "cjk+json",
        true,
    );
}
