//! §10.3 locus telemetry tests: the focused query stream's EMA centroid,
//! drift/seam readings on think's focus report, the manifest-centroid anchor,
//! and sidecar persistence across daemon restarts.

use braind::mcp::dispatch;
use braind::state::AppState;
use serde_json::{json, Value};
use std::sync::Arc;

async fn call(state: &Arc<AppState>, session: Option<&str>, name: &str, args: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0", "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": args}
    });
    let resp = dispatch(state, session, &req)
        .await
        .expect("dispatch failed");
    assert_eq!(
        resp["result"]["isError"],
        json!(false),
        "tool error in {name}: {}",
        resp["result"]
    );
    resp["result"]["structuredContent"].clone()
}

async fn state_with_hash_embedder(home: &std::path::Path) -> Arc<AppState> {
    // Locus math needs an embedder; inject the HashEmbedder double
    // (production has no hash backend — §5.1: mixed geometries corrupt).
    let h = Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    AppState::open_with_embedder(home, h.clone(), h)
        .await
        .unwrap()
}

async fn seed(state: &Arc<AppState>, brain: &str) -> String {
    call(state, None, "create_brain", json!({"name": brain})).await;
    let sid = call(state, None, "attach_brains", json!({"brains": [brain]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    call(state, Some(&sid), "learn", json!({"title": "tokio channels", "body": "async mpsc fan-in patterns", "kind": "fact", "topics": ["rust/async"]})).await;
    call(state, Some(&sid), "learn", json!({"title": "lance storage", "body": "columnar vector database files", "kind": "fact", "topics": ["db/lance"]})).await;
    sid
}

// ── 1. Focused think carries locus telemetry; sidecar persists ──────────────

#[tokio::test]
async fn focused_think_reports_locus_and_persists_sidecar() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_hash_embedder(home.path()).await;
    let sid = seed(&state, "lb").await;

    // First focused think: the locus initializes — no prior centroid, so no
    // step_drift; observations = 1.
    let r1 = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "async channel fan-in", "focus": "lb"}),
    )
    .await;
    let l1 = &r1["focus"]["locus"];
    assert!(l1.is_object(), "focus report must carry locus: {r1}");
    assert_eq!(l1["observations"], json!(1));
    assert!(l1.get("step_drift").is_none() || l1["step_drift"].is_null());
    assert_eq!(l1["seam"], json!(false));

    // Second focused think: drift vs the PRIOR centroid appears.
    let r2 = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "vector database storage", "focus": "lb"}),
    )
    .await;
    let l2 = &r2["focus"]["locus"];
    assert_eq!(l2["observations"], json!(2));
    assert!(
        l2["step_drift"].as_f64().is_some(),
        "second observation must carry step_drift: {r2}"
    );

    // The sidecar landed beside the manifest.
    let sidecar = home.path().join("brains").join("lb").join("locus.json");
    assert!(sidecar.exists(), "locus.json sidecar not written");

    // brain_status surfaces the summary.
    let status = call(&state, None, "brain_status", json!({"brain": "lb"})).await;
    assert_eq!(status["locus"]["observations"], json!(2));

    // An UNfocused think must not observe (the locus tracks the focused
    // stream only) and must not carry a focus report at all.
    let r3 = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "anything else"}),
    )
    .await;
    assert!(r3.get("focus").is_none() || r3["focus"].is_null());
    let status = call(&state, None, "brain_status", json!({"brain": "lb"})).await;
    assert_eq!(
        status["locus"]["observations"],
        json!(2),
        "unfocused think must not observe"
    );
}

// ── 2. Anchor = manifest centroid; present only once the manifest exists ────

#[tokio::test]
async fn anchor_drift_appears_after_manifest_refresh() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_hash_embedder(home.path()).await;
    let sid = seed(&state, "ab").await;

    // No manifest yet → no anchor reading.
    let r = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "async fan-in", "focus": "ab"}),
    )
    .await;
    assert!(
        r["focus"]["locus"].get("anchor_drift").is_none()
            || r["focus"]["locus"]["anchor_drift"].is_null(),
        "anchor_drift must be absent before a manifest exists: {r}"
    );

    // Refresh the manifest (the reconciliation/re-pin act, §10.3) …
    call(
        &state,
        None,
        "maintenance",
        json!({"brain": "ab", "op": "apply", "task": "manifest"}),
    )
    .await;

    // … and the anchor reading appears.
    let r = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "async fan-in again", "focus": "ab"}),
    )
    .await;
    let ad = r["focus"]["locus"]["anchor_drift"].as_f64();
    assert!(
        ad.is_some(),
        "anchor_drift must appear once the manifest centroid exists: {r}"
    );
    let ad = ad.unwrap();
    assert!(
        (0.0..=2.0).contains(&ad),
        "anchor_drift out of cosine-distance range: {ad}"
    );
}

// ── 3. Seam: a topic jump after a steady stream trips the relative boundary ─

#[tokio::test]
async fn seam_fires_on_topic_jump_after_steady_stream() {
    let home = tempfile::tempdir().unwrap();
    let state = state_with_hash_embedder(home.path()).await;
    let sid = seed(&state, "sb").await;

    // A steady stream: the identical query drifts 0.0 each step, so the
    // rolling boundary is exactly zero (μ=0, σ=0) once min_history builds.
    for _ in 0..6 {
        let r = call(
            &state,
            Some(&sid),
            "think",
            json!({"query": "async mpsc channel fan-in", "focus": "sb"}),
        )
        .await;
        assert_eq!(
            r["focus"]["locus"]["seam"],
            json!(false),
            "steady stream must not seam"
        );
    }

    // A hard topic jump: positive drift > μ+σ = 0 → seam.
    let r = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "columnar storage compaction internals", "focus": "sb"}),
    )
    .await;
    assert_eq!(
        r["focus"]["locus"]["seam"],
        json!(true),
        "topic jump after steady history must seam: {r}"
    );
}

// ── 4. The locus survives a daemon restart (sidecar reload) ─────────────────

#[tokio::test]
async fn locus_persists_across_restart() {
    let home = tempfile::tempdir().unwrap();
    {
        let state = state_with_hash_embedder(home.path()).await;
        let sid = seed(&state, "pb").await;
        call(
            &state,
            Some(&sid),
            "think",
            json!({"query": "async fan-in", "focus": "pb"}),
        )
        .await;
        call(
            &state,
            Some(&sid),
            "think",
            json!({"query": "channel patterns", "focus": "pb"}),
        )
        .await;
    }

    // A fresh AppState (same home, same embedder geometry) must resume the
    // stream from the sidecar, not restart it.
    let state = state_with_hash_embedder(home.path()).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["pb"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "yet more channels", "focus": "pb"}),
    )
    .await;
    assert_eq!(
        r["focus"]["locus"]["observations"],
        json!(3),
        "locus must resume from the sidecar after restart: {r}"
    );
}

// ── 5. Scoped job tokens never write loci (§7.3 write boundary) ─────────────

#[tokio::test]
async fn scoped_think_does_not_observe_the_locus() {
    use braind::mcp::dispatch_scoped;
    use braind::state::JobScope;

    let home = tempfile::tempdir().unwrap();
    let state = state_with_hash_embedder(home.path()).await;
    let sid = seed(&state, "jb").await;

    // Full-auth focused think: observes once.
    call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "async fan-in", "focus": "jb"}),
    )
    .await;

    // A job-scoped focused think — even one whose scope does NOT cover the
    // focus brain — is a permitted READ (§7.3), but it must not mutate the
    // brain's locus sidecar through the read surface, and job queries must
    // not pollute the agents' attention stream even in-scope.
    let scope = JobScope {
        job: "dream".into(),
        brains: vec!["somewhere-else".into()],
        expires_at: chrono::Utc::now() + chrono::Duration::minutes(10),
    };
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "think", "arguments":
            {"query": "unrelated maintenance sweep", "focus": "jb", "brains": ["jb"]}}});
    let resp = dispatch_scoped(&state, None, Some(&scope), &req)
        .await
        .expect("response");
    assert_eq!(
        resp["result"]["isError"],
        json!(false),
        "scoped think stays a permitted read: {}",
        resp["result"]
    );
    assert!(
        resp["result"]["structuredContent"]["focus"]["locus"].is_null(),
        "scoped think must not carry locus telemetry"
    );

    // The stream is untouched: still exactly one observation.
    let status = call(&state, None, "brain_status", json!({"brain": "jb"})).await;
    assert_eq!(
        status["locus"]["observations"],
        json!(1),
        "job-scoped think must not observe the locus"
    );
}
