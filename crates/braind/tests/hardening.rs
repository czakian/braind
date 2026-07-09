//! Production-hardening regression tests: caller-triggerable panics,
//! unclamped values, silent-penalty paths, and the one-bad-record
//! retrieval-poisoning class — each pinned by the review that found it.

use braind::mcp::dispatch;
use braind::state::AppState;
use serde_json::{json, Value};

async fn call(
    state: &std::sync::Arc<AppState>,
    session: Option<&str>,
    name: &str,
    args: Value,
) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": name, "arguments": args}});
    let resp = dispatch(state, session, &req).await.expect("response");
    let result = &resp["result"];
    assert_eq!(result["isError"], json!(false), "tool error: {result}");
    result["structuredContent"].clone()
}

/// Same dispatch, expecting a refusal: returns the error text.
async fn call_err(
    state: &std::sync::Arc<AppState>,
    session: Option<&str>,
    name: &str,
    args: Value,
) -> String {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": name, "arguments": args}});
    let resp = dispatch(state, session, &req).await.expect("response");
    let result = &resp["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected a refusal, got: {result}"
    );
    result["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn state_with_brain(home: &std::path::Path) -> std::sync::Arc<AppState> {
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home, h.clone(), h)
        .await
        .unwrap();
    call(&state, None, "create_brain", json!({"name": "perf"})).await;
    state
}

async fn attach(state: &std::sync::Arc<AppState>) -> String {
    let a = call(state, None, "attach_brains", json!({"brains": ["perf"]})).await;
    a["session_id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn expand_with_non_string_section_is_refused_not_a_panic() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let learned = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "# A\n\nbody"}),
    )
    .await;
    let id = learned["id"].as_str().unwrap().to_string();

    let err = call_err(
        &state,
        Some(&sid),
        "expand",
        json!({"id": id, "section": 42}),
    )
    .await;
    assert!(err.contains("section"), "must name the bad arg: {err}");
}

#[tokio::test]
async fn expand_neighbors_survives_huge_chunk_and_n() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let learned = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "b"}),
    )
    .await;
    let id = learned["id"].as_str().unwrap().to_string();

    // u64::MAX chunk/n: must not overflow/panic; returns a valid window.
    let v = call(
        &state,
        Some(&sid),
        "expand",
        json!({"id": id, "chunk": u64::MAX, "n": u64::MAX}),
    )
    .await;
    assert!(v.get("Chunks").is_some(), "expected a chunk window: {v}");
}

#[tokio::test]
async fn relearn_patch_clamps_confidence() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let learned = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "b"}),
    )
    .await;
    let id = learned["id"].as_str().unwrap().to_string();

    call(
        &state,
        Some(&sid),
        "relearn",
        json!({"id": id, "patch": {"confidence": 1e9}}),
    )
    .await;
    let rec = call(
        &state,
        Some(&sid),
        "expand",
        json!({"id": id, "view": "record"}),
    )
    .await;
    assert_eq!(rec["confidence"].as_f64().unwrap(), 1.0);
}

#[tokio::test]
async fn feedback_refuses_unknown_outcomes() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let learned = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "b"}),
    )
    .await;
    let id = learned["id"].as_str().unwrap().to_string();

    // A typo'd outcome used to EMA-drive utility toward 0 and wipe
    // verification age — journaled as legitimate.
    let err = call_err(
        &state,
        Some(&sid),
        "feedback",
        json!({"ids": [id.clone()], "outcome": "Used"}),
    )
    .await;
    assert!(err.contains("outcome"), "must name the bad arg: {err}");
    // The canonical spellings still work.
    call(
        &state,
        Some(&sid),
        "feedback",
        json!({"ids": [id], "outcome": "used"}),
    )
    .await;
}

#[tokio::test]
async fn attach_refuses_write_target_outside_the_attach_set() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    call(&state, None, "create_brain", json!({"name": "other"})).await;

    let err = call_err(
        &state,
        None,
        "attach_brains",
        json!({"brains": ["perf"], "write_target": "other"}),
    )
    .await;
    assert!(err.contains("write_target"), "{err}");
    // Nonexistent target refused the same way.
    call_err(
        &state,
        None,
        "attach_brains",
        json!({"brains": ["perf"], "write_target": "nope"}),
    )
    .await;
}

#[tokio::test]
async fn think_refuses_n_zero() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let err = call_err(&state, Some(&sid), "think", json!({"query": "q", "n": 0})).await;
    assert!(err.contains("n must be"), "{err}");
}

#[tokio::test]
async fn learn_refuses_unknown_tier_and_unknown_keys() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;
    let err = call_err(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "b", "tier": "sedd"}),
    )
    .await;
    assert!(err.contains("tier"), "{err}");
    let err = call_err(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "t", "body": "b", "topcs": ["typo"]}),
    )
    .await;
    assert!(err.contains("topcs"), "{err}");
}

/// The P1 poisoning class: one record the embedder cannot embed (hash
/// embedder: no alphanumeric tokens) must not take think — or later learns —
/// down for the whole brain. It lands unembedded (unsearchable) and every
/// sibling stays retrievable.
#[tokio::test]
async fn one_unembeddable_record_does_not_poison_the_brain() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;

    call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "tokio channels", "body": "mpsc beats crossbeam for fan-in"}),
    )
    .await;
    // Emoji-only: hash tokens() yields nothing → embed error. The learn
    // still commits (the dup gate is best-effort)...
    call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "🔥🚀", "body": "🎉"}),
    )
    .await;

    // ...and the brain keeps working: think retrieves the healthy record,
    // and further learns pass the (index-building) dup gate.
    let resp = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "tokio channel fan-in"}),
    )
    .await;
    let titles: Vec<&str> = resp["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].as_str().unwrap())
        .collect();
    assert!(titles.contains(&"tokio channels"), "got {titles:?}");

    call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "postgres vacuum", "body": "autovacuum tuning notes"}),
    )
    .await;
}

/// Superseded records must not satisfy the learn title gate — the gate would
/// point the writer at exactly the record the supersede retired.
#[tokio::test]
async fn superseded_records_do_not_gate_new_learns() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_brain(home.path()).await;
    let sid = attach(&state).await;

    let learned = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "the finding", "body": "v1"}),
    )
    .await;
    let id = learned["id"].as_str().unwrap().to_string();
    call(
        &state,
        Some(&sid),
        "relearn",
        json!({"id": id, "supersede_with": {"title": "the finding, revised", "body": "v2"}}),
    )
    .await;

    // Same title as the retired record: must land fresh, not duplicate_of.
    let again = call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "the finding", "body": "a new, distinct line of evidence"}),
    )
    .await;
    assert!(
        again.get("duplicate_of").is_none(),
        "gated by a superseded record: {again}"
    );
}
