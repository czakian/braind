//! §7.3 scoped job tokens + §10.1 harvest queue: a runaway background
//! runner can't touch brains outside its grant, and hook-enqueued harvest
//! requests become scoped runner invocations.

use std::time::Duration;

use braind::mcp::{dispatch_scoped, mint_scoped_token};
use braind::scheduler::process_harvest_once;
use braind::state::{AppState, AuthLevel, JobScope};
use serde_json::{json, Value};

async fn call_scoped(
    state: &std::sync::Arc<AppState>,
    session: Option<&str>,
    scope: Option<&JobScope>,
    name: &str,
    args: Value,
) -> (bool, Value) {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": name, "arguments": args}});
    let resp = dispatch_scoped(state, session, scope, &req)
        .await
        .expect("response");
    let result = &resp["result"];
    (
        result["isError"] == json!(true),
        result["structuredContent"].clone(),
    )
}

fn scope(job: &str, brains: &[&str]) -> JobScope {
    JobScope {
        job: job.into(),
        brains: brains.iter().map(|s| s.to_string()).collect(),
        expires_at: chrono::Utc::now() + chrono::Duration::minutes(10),
    }
}

#[tokio::test]
async fn job_scope_bounds_the_write_surface() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    for b in ["alpha", "beta"] {
        let (err, _) = call_scoped(&state, None, None, "create_brain", json!({"name": b})).await;
        assert!(!err);
    }
    let s = scope("prune", &["alpha"]);

    // Registry-shaping and import/export need the host token.
    for (tool, args) in [
        ("create_brain", json!({"name": "gamma"})),
        (
            "import_corpus",
            json!({"brain": "alpha", "sources": ["/tmp"]}),
        ),
        ("export_brain", json!({"brain": "alpha"})),
    ] {
        let (err, _) = call_scoped(&state, None, Some(&s), tool, args).await;
        assert!(err, "{tool} must be denied to job tokens");
    }

    // Attach: explicit, and only inside the grant.
    let (err, _) = call_scoped(&state, None, Some(&s), "attach_brains", json!({})).await;
    assert!(err, "empty attach must be rejected for job tokens");
    let (err, _) = call_scoped(
        &state,
        None,
        Some(&s),
        "attach_brains",
        json!({"brains": ["beta"]}),
    )
    .await;
    assert!(err, "out-of-scope attach must be rejected");
    let (err, attach) = call_scoped(
        &state,
        None,
        Some(&s),
        "attach_brains",
        json!({"brains": ["alpha"]}),
    )
    .await;
    assert!(!err);
    let sid = attach["session_id"].as_str().unwrap().to_string();

    // Writes: session-target inside scope works; explicit brain= outside fails.
    let (err, _) = call_scoped(
        &state,
        Some(&sid),
        Some(&s),
        "learn",
        json!({"title": "in scope", "body": "b", "kind": "fact"}),
    )
    .await;
    assert!(!err, "in-scope learn must pass");
    let (err, _) = call_scoped(
        &state,
        Some(&sid),
        Some(&s),
        "learn",
        json!({"title": "out", "body": "b", "kind": "fact", "brain": "beta"}),
    )
    .await;
    assert!(err, "out-of-scope learn must be rejected");
    let (err, _) = call_scoped(
        &state,
        Some(&sid),
        Some(&s),
        "maintenance",
        json!({"brain": "beta", "task": "prune"}),
    )
    .await;
    assert!(err, "out-of-scope maintenance must be rejected");

    // Reads stay open: the scope bounds writes, not sight (§7.3).
    let (err, _) = call_scoped(&state, Some(&sid), Some(&s), "think", json!({"query": "x"})).await;
    assert!(!err);
}

#[tokio::test]
async fn token_mint_resolve_expire() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();

    assert!(matches!(
        state.auth(&state.token.clone()).await,
        Some(AuthLevel::Full)
    ));
    assert!(state.auth("bt_nonsense").await.is_none());

    let live = state
        .mint_job_token("prune", vec!["alpha".into()], Duration::from_secs(60))
        .await;
    match state.auth(&live).await {
        Some(AuthLevel::Job(s)) => {
            assert_eq!(s.job, "prune");
            assert_eq!(s.brains, vec!["alpha".to_string()]);
        }
        _ => panic!("live job token must resolve to its scope"),
    }

    let dead = state
        .mint_job_token("prune", vec!["alpha".into()], Duration::from_secs(0))
        .await;
    assert!(
        state.auth(&dead).await.is_none(),
        "expired token must not resolve"
    );
}

#[tokio::test]
async fn harvest_queue_processes_and_scopes() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    let (err, _) = call_scoped(&state, None, None, "create_brain", json!({"name": "proj"})).await;
    assert!(!err);
    let (_, attach) = call_scoped(
        &state,
        None,
        None,
        "attach_brains",
        json!({"brains": ["proj"]}),
    )
    .await;
    let sid = attach["session_id"].as_str().unwrap().to_string();

    let pending = home.path().join("state/harvest/pending");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(
        pending.join("h1.json"),
        json!({"session_id": sid, "transcript_path": "/tmp/t.jsonl", "trigger": "stop"})
            .to_string(),
    )
    .unwrap();
    std::fs::write(pending.join("junk.json"), "not json").unwrap();

    let runner: Vec<String> = vec!["sh".into(), "-c".into(), "echo harvested".into()];
    let n = process_harvest_once(&state, &runner).await;
    assert_eq!(n, 1, "one well-formed request processed");
    assert!(home.path().join("state/harvest/done/h1.json").exists());
    assert!(home.path().join("state/harvest/failed/junk.json").exists());
    let reports = home.path().join("brains/proj/reports");
    assert!(
        std::fs::read_dir(&reports).unwrap().next().is_some(),
        "harvest report written"
    );

    // Queue drained: second pass is a no-op.
    assert_eq!(process_harvest_once(&state, &runner).await, 0);
}

/// §1g: the overseer obtains its `maintenance-audit`-scoped token from the
/// daemon's host-token-gated mint path (job tokens live in daemon memory, so
/// they can't be pre-provisioned). Host token mints; anything else is refused;
/// the minted token resolves to exactly the requested scope and can then write
/// only inside it.
#[tokio::test]
async fn mint_endpoint_is_host_gated_and_yields_a_scoped_token() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    let (err, _) = call_scoped(
        &state,
        None,
        None,
        "create_brain",
        json!({"name": "maintenance-audit"}),
    )
    .await;
    assert!(!err);

    // Wrong bearer → refused.
    assert!(mint_scoped_token(
        &state,
        "bt_wrong",
        "overseer",
        vec!["maintenance-audit".into()],
        3600
    )
    .await
    .is_err());
    // Empty scope → refused (a runaway all-brains token must never be mintable this way).
    assert!(
        mint_scoped_token(&state, &state.token, "overseer", vec![], 3600)
            .await
            .is_err()
    );

    // Host token → a live token scoped to maintenance-audit only.
    let host = state.token.clone();
    let token = mint_scoped_token(
        &state,
        &host,
        "overseer",
        vec!["maintenance-audit".into()],
        3600,
    )
    .await
    .expect("host token mints");
    match state.auth(&token).await {
        Some(AuthLevel::Job(s)) => {
            assert_eq!(s.job, "overseer");
            assert_eq!(s.brains, vec!["maintenance-audit".to_string()]);
        }
        _ => panic!("minted token must resolve to its scope"),
    }

    // The minted token can write to its brain but not elsewhere.
    let s = scope("overseer", &["maintenance-audit"]);
    let (err, _) = call_scoped(&state, None, Some(&s), "learn",
        json!({"title": "experiment log", "body": "b", "kind": "decision", "brain": "maintenance-audit"})).await;
    assert!(!err, "in-scope audit write must pass");
    let (err, _) = call_scoped(&state, None, None, "create_brain", json!({"name": "real"})).await;
    assert!(!err);
    let (err, _) = call_scoped(
        &state,
        None,
        Some(&s),
        "learn",
        json!({"title": "leak", "body": "b", "kind": "fact", "brain": "real"}),
    )
    .await;
    assert!(err, "overseer token must not write real brains");
}

/// Sessionless brain:ulid refs must not widen a job token's write surface:
/// the ref's prefix is checked against the grant before dispatch.
#[tokio::test]
async fn ref_prefix_cannot_escape_job_scope() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    for b in ["alpha", "beta"] {
        let (err, _) = call_scoped(&state, None, None, "create_brain", json!({"name": b})).await;
        assert!(!err);
    }
    let (err, learned) = call_scoped(
        &state,
        None,
        None,
        "learn",
        json!({"title": "beta fact", "body": "b", "kind": "fact", "brain": "beta"}),
    )
    .await;
    assert!(!err, "sessionless learn with explicit brain must pass");
    let beta_ref = format!("beta:{}", learned["id"].as_str().unwrap());

    let s = scope("prune", &["alpha"]);
    for (tool, args) in [
        (
            "relearn",
            json!({"id": beta_ref, "patch": {"body": "hijacked"}}),
        ),
        ("forget", json!({"id": beta_ref})),
        ("feedback", json!({"ids": [beta_ref], "outcome": "stale"})),
    ] {
        let (err, out) = call_scoped(&state, None, Some(&s), tool, args).await;
        assert!(err, "{tool} via out-of-scope ref must be denied: {out}");
    }
    // In-scope refs still work sessionless under the job token.
    let (err, learned) = call_scoped(
        &state,
        None,
        Some(&s),
        "learn",
        json!({"title": "alpha fact", "body": "b", "kind": "fact", "brain": "alpha"}),
    )
    .await;
    assert!(!err);
    let alpha_ref = format!("alpha:{}", learned["id"].as_str().unwrap());
    let (err, _) = call_scoped(
        &state,
        None,
        Some(&s),
        "feedback",
        json!({"ids": [alpha_ref], "outcome": "used"}),
    )
    .await;
    assert!(!err, "in-scope ref feedback must pass");
}

/// §13.2 via plain `learn`: a scoped job token's writes carry actor.job, so
/// the provenance gate never blesses runner-written command evidence — only
/// interactive (host-token) writes bless.
#[tokio::test]
async fn job_token_learn_never_blesses_command_evidence() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    let (err, _) = call_scoped(&state, None, None, "create_brain", json!({"name": "alpha"})).await;
    assert!(!err);
    let ev = json!([{"type": "command", "ref": "cargo test -p alpha", "expect": "exit 0"}]);

    let (err, human) = call_scoped(
        &state,
        None,
        None,
        "learn",
        json!({"title": "human procedure", "body": "b", "kind": "procedure",
               "brain": "alpha", "evidence": ev}),
    )
    .await;
    assert!(!err);
    let s = scope("harvest", &["alpha"]);
    let (err, runner) = call_scoped(
        &state,
        None,
        Some(&s),
        "learn",
        json!({"title": "runner procedure", "body": "b", "kind": "procedure",
               "brain": "alpha", "evidence": ev}),
    )
    .await;
    assert!(!err);

    let brain = state.registry.get("alpha").await.unwrap();
    let human_rec = brain
        .get(human["id"].as_str().unwrap().parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let runner_rec = brain
        .get(runner["id"].as_str().unwrap().parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(
        human_rec.evidence[0].interactive_ok,
        "interactive learn blesses command evidence"
    );
    assert!(
        !runner_rec.evidence[0].interactive_ok,
        "job-token learn must not bless"
    );
}
