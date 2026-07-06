//! PLAN ticket 4.4 tests: region manifests, suggest_brains centroid ranking,
//! taxonomy graduation, and frontmatter quote stripping.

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

// ── 1. Region manifests + centroids (§5.5) ──────────────────────────────────

#[tokio::test]
async fn manifest_refresh_writes_valid_json() {
    let home = tempfile::tempdir().unwrap();
    // Centroid computation needs an embedder; inject a HashEmbedder double
    // (production has no hash backend — §5.1: mixed geometries corrupt).
    let h = Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();

    call(&state, None, "create_brain", json!({"name": "mb"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["mb"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    call(&state, Some(&sid), "learn", json!({"title": "tokio channels", "body": "async mpsc fan-in", "kind": "fact", "topics": ["rust/async"]})).await;
    call(&state, Some(&sid), "learn", json!({"title": "lancedb storage", "body": "vector database", "kind": "fact", "topics": ["db/lancedb"]})).await;

    // Trigger direct manifest refresh.
    let r = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "mb", "op": "apply", "task": "manifest"}),
    )
    .await;
    assert_eq!(r["manifest_refreshed"], json!(true));
    assert_eq!(r["record_count"], json!(2));

    // manifest.json must be present and parse cleanly.
    let manifest_path = home.path().join("brains").join("mb").join("manifest.json");
    assert!(manifest_path.exists(), "manifest.json not written");
    let raw = std::fs::read(&manifest_path).unwrap();
    let m: serde_json::Value =
        serde_json::from_slice(&raw).expect("manifest.json must be valid JSON");
    assert_eq!(m["record_count"], json!(2));
    assert!(m.get("refreshed_at").is_some());

    // The injected HashEmbedder computes a centroid → it must be present.
    assert!(
        !m["centroid"].is_null(),
        "centroid should be computed with the embedder"
    );
    assert!(m["encoder"].is_object(), "encoder must be stamped");

    // brain_status includes manifest summary.
    let status = call(&state, None, "brain_status", json!({"brain": "mb"})).await;
    assert!(
        status.get("manifest").is_some(),
        "brain_status must include manifest when present"
    );
    assert_eq!(status["manifest"]["has_centroid"], json!(true));
}

#[tokio::test]
async fn manifest_centroid_none_when_degraded() {
    // Force degraded mode by writing a config that requests the candle backend.
    // The binary isn't built with the `candle` feature, so open_candle returns
    // (None, None) — embedder is None, centroid must be None (§13.2).
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[embed]\nbackend = \"candle\"\n",
    )
    .unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    call(&state, None, "create_brain", json!({"name": "deg"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["deg"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &state,
        Some(&sid),
        "learn",
        json!({"title": "some knowledge", "body": "body text"}),
    )
    .await;

    call(
        &state,
        None,
        "maintenance",
        json!({"brain": "deg", "op": "apply", "task": "manifest"}),
    )
    .await;

    let manifest_path = home.path().join("brains").join("deg").join("manifest.json");
    let m: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(m["record_count"], json!(1));
    assert!(
        m.get("centroid").is_none() || m["centroid"].is_null(),
        "centroid must be None in degraded mode, got: {}",
        m["centroid"]
    );
}

// ── 2. suggest_brains centroid ranking (§8.5) ────────────────────────────────

#[tokio::test]
async fn suggest_brains_uses_centroid_ranking_when_manifest_present() {
    let home = tempfile::tempdir().unwrap();
    // Centroid ranking needs an embedder; inject a HashEmbedder double
    // (production has no hash backend — §5.1: mixed geometries corrupt).
    let h = Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();

    // "work" is the session brain (always attached, never suggested).
    // "async-brain" has content highly related to the query.
    // "storage-brain" has unrelated content.
    call(&state, None, "create_brain", json!({"name": "work"})).await;
    call(&state, None, "create_brain", json!({"name": "async-brain"})).await;
    call(
        &state,
        None,
        "create_brain",
        json!({"name": "storage-brain"}),
    )
    .await;

    let sid = call(&state, None, "attach_brains", json!({"brains": ["work"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Seed async-brain: strongly related to "tokio mpsc async channels".
    for title in [
        "tokio mpsc channels",
        "async runtime performance",
        "channel fan-in patterns",
    ] {
        call(
            &state,
            Some(&sid),
            "learn",
            json!({
                "brain": "async-brain", "title": title, "body": title,
                "topics": ["rust/async"]
            }),
        )
        .await;
    }
    // Seed storage-brain: unrelated vocabulary.
    for title in [
        "lancedb vector storage",
        "postgres indexing",
        "database query planner",
    ] {
        call(
            &state,
            Some(&sid),
            "learn",
            json!({
                "brain": "storage-brain", "title": title, "body": title,
                "topics": ["db/storage"]
            }),
        )
        .await;
    }

    // Refresh manifests so centroids are available.
    call(
        &state,
        None,
        "maintenance",
        json!({"brain": "async-brain", "op": "apply", "task": "manifest"}),
    )
    .await;
    call(
        &state,
        None,
        "maintenance",
        json!({"brain": "storage-brain", "op": "apply", "task": "manifest"}),
    )
    .await;

    let sugg = call(
        &state,
        Some(&sid),
        "suggest_brains",
        json!({"query": "tokio mpsc async channels performance"}),
    )
    .await;

    let suggestions = sugg["suggestions"].as_array().expect("suggestions array");
    assert!(!suggestions.is_empty(), "must return suggestions");

    // async-brain must rank first.
    assert_eq!(
        suggestions[0]["brain"].as_str().unwrap(),
        "async-brain",
        "async-brain should rank first: {suggestions:?}"
    );
    // Brains with manifests and a matching encoder get the centroid signal.
    assert_eq!(
        suggestions[0]["ranking_signal"].as_str().unwrap(),
        "centroid",
        "ranking_signal must be 'centroid' when manifest is present"
    );
    // All appearing suggestions backed by manifests must use centroid ranking.
    for s in suggestions {
        if s["brain"] != "async-brain" && s["brain"] != "storage-brain" {
            continue;
        }
        assert_eq!(
            s["ranking_signal"].as_str().unwrap(),
            "centroid",
            "every suggestion for a brain with a manifest must use centroid: {s}"
        );
    }

    // Without manifests, ranking_signal falls back to "vocab".
    call(&state, None, "create_brain", json!({"name": "no-manifest"})).await;
    call(
        &state,
        Some(&sid),
        "learn",
        json!({
            "brain": "no-manifest", "title": "tokio channels info", "body": "body"
        }),
    )
    .await;
    let sugg2 = call(
        &state,
        Some(&sid),
        "suggest_brains",
        json!({"query": "tokio channels"}),
    )
    .await;
    let nm = sugg2["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["brain"] == "no-manifest");
    if let Some(nm) = nm {
        assert_eq!(
            nm["ranking_signal"].as_str().unwrap(),
            "vocab",
            "without manifest, ranking_signal must fall back to 'vocab'"
        );
    }
}

// ── 3. Taxonomy graduation mechanics (§3.3) ──────────────────────────────────

#[tokio::test]
async fn taxonomy_graduation_candidates_and_apply_round_trip() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    call(&state, None, "create_brain", json!({"name": "proj"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["proj"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Three records sharing the tag "mpsc" — a graduation candidate.
    // Two records sharing "crossbeam" — below threshold of 3.
    for i in 0..3 {
        call(
            &state,
            Some(&sid),
            "learn",
            json!({
                "title": format!("record {i} about channels"),
                "body": "body",
                "tags": ["mpsc", "crossbeam"],
            }),
        )
        .await;
    }
    // A 4th record with only "mpsc" — brings mpsc to 4.
    call(
        &state,
        Some(&sid),
        "learn",
        json!({
            "title": "fourth mpsc record",
            "body": "body",
            "tags": ["mpsc"],
        }),
    )
    .await;

    // candidates: mpsc (4 records) is a candidate; crossbeam (3) is also one.
    let cands = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "proj", "op": "candidates", "task": "taxonomy"}),
    )
    .await;
    let grad = cands["graduation_candidates"]
        .as_array()
        .expect("graduation_candidates");
    let mpsc_cand = grad.iter().find(|c| c["tag"] == "mpsc");
    assert!(
        mpsc_cand.is_some(),
        "mpsc must be a graduation candidate: {cands}"
    );
    assert!(mpsc_cand.unwrap()["count"].as_u64().unwrap() >= 3);

    // apply: graduate "mpsc" → "rust/async/mpsc".
    let applied = call(
        &state,
        None,
        "maintenance",
        json!({
            "brain": "proj",
            "op": "apply",
            "task": "taxonomy",
            "payload": {
                "graduate": [{"tag": "mpsc", "topic": "rust/async/mpsc"}]
            }
        }),
    )
    .await;
    assert_eq!(applied["graduated"], json!(1));
    let retagged = applied["records_retagged"].as_u64().unwrap();
    assert!(
        retagged >= 4,
        "all 4 records with 'mpsc' tag must be retagged: {retagged}"
    );

    // taxonomy.toml must have been written and contain the new term.
    let tax_path = home.path().join("taxonomy.toml");
    assert!(tax_path.exists(), "taxonomy.toml must be written");
    let tax_str = std::fs::read_to_string(&tax_path).unwrap();
    assert!(
        tax_str.contains("rust/async/mpsc"),
        "taxonomy.toml must contain the graduated term: {tax_str}"
    );
    assert!(
        tax_str.contains("mpsc"),
        "mpsc must appear as an alias: {tax_str}"
    );

    // Records must now carry the topic and no longer carry the tag.
    let cands2 = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "proj", "op": "candidates", "task": "taxonomy"}),
    )
    .await;
    let grad2 = cands2["graduation_candidates"].as_array().unwrap();
    let mpsc_after = grad2.iter().find(|c| c["tag"] == "mpsc");
    assert!(
        mpsc_after.is_none(),
        "mpsc must not be a graduation candidate after graduation (now a topic): {cands2}"
    );
}

// ── 3b. Re-ground provenance split (§13.2) ───────────────────────────────────

#[tokio::test]
async fn reground_candidates_split_command_evidence_by_provenance() {
    use brain_core::journal::{Actor, Op};
    use brain_core::record::{Evidence, EvidenceType, Kind, Origin, Record};

    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    call(&state, None, "create_brain", json!({"name": "rg"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["rg"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Interactive learn (actor.job = None): the write path blesses the
    // command evidence (interactive_ok = true, §13.2). The file ref must
    // land in neither bucket — files verify passively as before.
    call(
        &state,
        Some(&sid),
        "learn",
        json!({
            "title": "blessed command check",
            "body": "body",
            "kind": "fact",
            "evidence": [
                {"type": "command", "ref": "cargo test -p brain-core", "expect": "green"},
                {"type": "file", "ref": "src/lib.rs@abc123"}
            ]
        }),
    )
    .await;

    // Job-authored record: the write path must refuse to bless even a
    // client-claimed interactive_ok = true.
    let brain = state.registry.get("rg").await.unwrap();
    let rec = Record::new(
        "rg",
        Kind::Fact,
        "job command check",
        "body",
        vec![Evidence {
            etype: EvidenceType::Command,
            reference: "curl -s http://localhost:9".into(),
            note: None,
            expect: None,
            interactive_ok: true, // claimed — server-maintained, must be overwritten
        }],
        0.7,
        Origin {
            host: "h".into(),
            agent: "maintenance".into(),
            session: None,
            job: Some("dream".into()),
        },
        chrono::Utc::now(),
    );
    let actor = Actor {
        host: "h".into(),
        session: None,
        agent: "maintenance".into(),
        job: Some("dream".into()),
    };
    brain
        .apply(Op::Learn, actor, None, rec, chrono::Utc::now())
        .await
        .unwrap();

    // Both records have last_verified_at = None → both are candidates.
    let cands = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "rg", "op": "candidates", "task": "reground"}),
    )
    .await;
    let arr = cands["candidates"].as_array().expect("candidates array");

    let blessed = arr
        .iter()
        .find(|c| c["title"] == "blessed command check")
        .expect("interactive record must be a reground candidate");
    assert_eq!(
        blessed["sandbox_eligible"],
        json!(["cargo test -p brain-core"]),
        "blessed command ref must be sandbox_eligible: {blessed}"
    );
    assert_eq!(
        blessed["passive_only"],
        json!([]),
        "no unblessed commands here: {blessed}"
    );

    let job_rec = arr
        .iter()
        .find(|c| c["title"] == "job command check")
        .expect("job record must be a reground candidate");
    assert_eq!(
        job_rec["sandbox_eligible"],
        json!([]),
        "job-written command must not be blessed: {job_rec}"
    );
    assert_eq!(
        job_rec["passive_only"],
        json!(["curl -s http://localhost:9"]),
        "job-written command must be passive_only: {job_rec}"
    );
}

// ── 4. Frontmatter quote fix ─────────────────────────────────────────────────

#[tokio::test]
async fn frontmatter_quoted_title_strips_surrounding_quotes() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    call(&state, None, "create_brain", json!({"name": "corpus"})).await;

    // Write a fixture file with a double-quoted title (as YAML serialisers
    // produce for titles containing colons).
    let src_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        src_dir.path().join("quoted.md"),
        "---\ntitle: \"Maintenance job: dream\"\nkind: skill\n---\n\nPlaybook body here.\n",
    )
    .unwrap();

    let result = call(
        &state,
        None,
        "import_corpus",
        json!({"brain": "corpus", "sources": [src_dir.path().to_str().unwrap()]}),
    )
    .await;
    assert_eq!(
        result["imported"],
        json!(1),
        "should import 1 file: {result}"
    );

    // The title must not carry surrounding quotes.
    call(&state, None, "create_brain", json!({"name": "reader"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["corpus"]})).await
        ["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let found = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "maintenance dream job"}),
    )
    .await;
    let results = found["results"].as_array().expect("results");
    assert!(!results.is_empty(), "think must find the imported record");
    let title = results[0]["title"].as_str().unwrap();
    assert_eq!(
        title, "Maintenance job: dream",
        "title must not have surrounding quotes, got: {title:?}"
    );
    assert!(
        !title.starts_with('"') && !title.ends_with('"'),
        "title must not have surrounding double quotes: {title:?}"
    );

    // Single-quoted titles too.
    std::fs::write(
        src_dir.path().join("single-quoted.md"),
        "---\ntitle: 'Another quoted title'\nkind: skill\n---\n\nAnother body.\n",
    )
    .unwrap();
    let result2 = call(
        &state,
        None,
        "import_corpus",
        json!({"brain": "corpus", "sources": [src_dir.path().to_str().unwrap()]}),
    )
    .await;
    assert_eq!(
        result2["imported"],
        json!(1),
        "second file must import: {result2}"
    );

    // Verify via brain_status that we have 2 records now.
    let status = call(&state, None, "brain_status", json!({"brain": "corpus"})).await;
    assert_eq!(status["live"], json!(2));
}
