//! M1 re-check contract: think pages priced by the corrected
//! heuristic (`TokenCounter`) must not drift unboundedly from the
//! external real tokenizer the candle path loads — BAAI/bge-m3
//! XLM-R, pinned revision 5617a9f… (same file `token-audit` counts
//! with, SHA-256 asserted below). Covers routing + navigation
//! fixture prose, and an adversarial CJK chunk + JSON row + JSON
//! view page, with realistic envelope fields (ULID pointers, real
//! titles/topics/breadcrumb, full follow views, leads).
//!
//! **Normative bound** (the M1 contract in
//! docs/IMPROVEMENT-MILESTONES.md): a budget-respecting page has
//! `real <= budget + ENVELOPE_OVERHEAD_TOKENS`, one allowance for the
//! whole page. This test does not assert it, and it does not hold for
//! every page. Measured 2026-12-18 at a charge of 140, serialised pages
//! recounted above their charged cost by +181 per envelope (routing),
//! +217 (navigation: one envelope, page wrapper included) and +100
//! (CJK+JSON). At the current charge of 224 those figures give residuals
//! of +97, +133 and +16 per envelope, so a fully spent page of four
//! routing envelopes exceeds its budget by about 388 tokens. These
//! figures at 224 are derived by arithmetic, not measured: re-run the
//! ignored test below and compare its `real` and `charged` lines.
//!
//! What the ignored test asserts is a regression guard on the measured
//! drift (`REAL_STRUCTURAL_SLACK_PER_ENVELOPE`), so that it cannot grow
//! unnoticed.
//!
//! Ignored by default: it needs the pinned `tokenizer.json` in the
//! local HF cache (`~/.braind/models` or `~/.cache/huggingface`),
//! or `BRAIN_EVALS_BGE_M3_TOKENIZER` pointing at it. Run:
//! `cargo test -p brain-evals --test real_tokenizer_contract -- --ignored`

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use brain_core::{BrainName, Pointer};
use brain_search::envelope::{
    Envelope, Follow, Lead, Payload, ThinkResponse, ENVELOPE_OVERHEAD_TOKENS,
};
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

/// Real tokens the structure of one envelope costs beyond its excerpt
/// and leads: the worst measured class (routing, 140 charged + 181
/// uncharged) and a margin of 4.
const REAL_STRUCTURAL_TOKENS_PER_ENVELOPE: usize = 325;
/// The per-envelope drift allowed above the charged cost: what the charge
/// leaves of the structure. It is derived from the charge, so a
/// recalibration cannot loosen the pin.
const REAL_STRUCTURAL_SLACK_PER_ENVELOPE: usize =
    REAL_STRUCTURAL_TOKENS_PER_ENVELOPE - ENVELOPE_OVERHEAD_TOKENS;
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
    // The mode env is process-global: the caller holds `accounting_env`.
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

/// The accounting mode is read from the process environment; the tests
/// that set or depend on it take turns.
fn accounting_env() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn routing_page() -> ThinkResponse {
    let routing: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixtures().join("routing/corpus.json")).unwrap(),
    )
    .unwrap();
    page(
        routing["records"]
            .as_array()
            .unwrap()
            .iter()
            .take(4)
            .enumerate()
            .map(|(i, r)| chunk_env(r["body"].as_str().unwrap().to_string(), i, 1))
            .collect(),
    )
}

fn navigation_page() -> ThinkResponse {
    let book = std::fs::read_to_string(fixtures().join("navigation/book.md")).unwrap();
    let prose: String = book.chars().skip(200).take(1200).collect();
    page(vec![chunk_env(prose, 0, 1)])
}

/// Adversarial CJK chunk + JSON row + JSON view page.
fn cjk_json_page() -> ThinkResponse {
    let cjk = "向量检索系统必须在查询时返回最相关的文档片段，而不是仅仅依赖关键词匹配。".repeat(6);
    page(vec![chunk_env(cjk, 0, 1), row_env(), view_env()])
}

/// The envelope charge in force when the drift figures were measured.
const MEASURED_CHARGE: usize = 140;

/// The recorded real-tokenizer figures, carried to the current charge,
/// must sit inside the pinned allowance, and the allowance must be tight
/// enough that every envelope growing by 80 real tokens breaks it.
#[test]
fn drift_allowance_follows_the_envelope_charge() {
    let _env = accounting_env();
    std::env::remove_var("BRAIND_TOKEN_ACCOUNTING");
    // (label, page, measured real-minus-charged per envelope, is a worst class)
    for (label, page, drift, worst) in [
        ("routing", routing_page(), 181, true),
        ("navigation", navigation_page(), 217, true),
        ("cjk+json", cjk_json_page(), 100, false),
    ] {
        let envelopes = page.results.len();
        let real =
            charged(&page) + (MEASURED_CHARGE + drift - ENVELOPE_OVERHEAD_TOKENS) * envelopes;
        assert!(
            real <= bound(&page),
            "{label}: recorded real {real} exceeds the pinned bound {}",
            bound(&page)
        );
        if worst {
            assert!(
                real + 80 * envelopes > bound(&page),
                "{label}: the pinned bound {} absorbs 80 more tokens per envelope over {real}",
                bound(&page)
            );
        }
    }
}

#[test]
#[ignore = "needs pinned bge-m3 tokenizer.json in the local HF cache"]
fn real_tokenizer_recounts_routing_navigation_and_cjk_json_pages() {
    let _env = accounting_env();
    let tok = load_tokenizer();
    assert_page(&tok, &routing_page, "routing", true);
    assert_page(&tok, &navigation_page, "navigation", false);
    assert_page(&tok, &cjk_json_page, "cjk+json", true);
}
