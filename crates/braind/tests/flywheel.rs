//! Phase 4 exit tests: seed the toolbox/personas regions from the repo
//! corpora via import_corpus, fetch a job prompt from the toolbox, and run
//! the candidates → judge → apply loop with tier guarantees enforced.

use braind::mcp::{dispatch, dispatch_scoped};
use braind::scheduler::job_prompt;
use braind::state::{AppState, JobScope};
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
    assert_eq!(
        resp["result"]["isError"],
        json!(false),
        "tool error: {}",
        resp["result"]
    );
    resp["result"]["structuredContent"].clone()
}

fn repo_dir(sub: &str) -> String {
    format!(
        "{}/{sub}",
        env!("CARGO_MANIFEST_DIR").trim_end_matches("/crates/braind")
    )
}

#[tokio::test]
async fn corpus_import_seeds_toolbox_and_personas() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();

    call(&state, None, "create_brain", json!({"name": "toolbox"})).await;
    call(&state, None, "create_brain", json!({"name": "personas"})).await;

    // Seed from the repo's actual corpora (PLAN 4.6 content).
    let skills = call(
        &state,
        None,
        "import_corpus",
        json!({"brain": "toolbox", "sources": [repo_dir("skills")]}),
    )
    .await;
    assert!(
        skills["imported"].as_u64().unwrap() >= 18,
        "skills corpus: {skills}"
    );
    let personas = call(
        &state,
        None,
        "import_corpus",
        json!({"brain": "personas", "sources": [repo_dir("personas")]}),
    )
    .await;
    // 9 personas (README excluded); Overseer merged into Orchestrator as its
    // maintenance-overseer duty (8cbd93e).
    assert_eq!(
        personas["imported"].as_u64().unwrap(),
        9,
        "README excluded: {personas}"
    );
    // Frontmatter link declarations resolved into real §3.3 edges — the
    // persona → toolbox `requires` edges land because toolbox seeded first.
    assert!(
        personas["links"].as_u64().unwrap() >= 20,
        "persona edges resolved: {personas}"
    );
    assert_eq!(
        personas["unresolved_links"].as_array().unwrap().len(),
        0,
        "no dangling seed links: {personas}"
    );

    // Idempotent: re-import skips everything.
    let again = call(
        &state,
        None,
        "import_corpus",
        json!({"brain": "toolbox", "sources": [repo_dir("skills")]}),
    )
    .await;
    assert_eq!(again["imported"], json!(0));
    assert!(again["skipped"].as_u64().unwrap() >= 16);

    // Everything landed at tier seed → prune finds no candidates there.
    let status = call(&state, None, "brain_status", json!({"brain": "toolbox"})).await;
    assert_eq!(
        status["seed_tier"], status["live"],
        "all corpus records seed-tier"
    );
    let prune = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "toolbox", "task": "prune", "op": "candidates"}),
    )
    .await;
    assert_eq!(
        prune["candidates"].as_array().unwrap().len(),
        0,
        "seed corpus is never pruned"
    );

    // The dream job prompt now comes from the toolbox, not the fallback.
    let prompt = job_prompt(&state, "dream").await;
    assert!(
        prompt.to_lowercase().contains("replay"),
        "toolbox-sourced dream prompt: {prompt}"
    );

    // Personas are searchable: /dev architect finds the role.
    let sid = call(
        &state,
        None,
        "attach_brains",
        json!({"brains": ["personas", "toolbox"]}),
    )
    .await["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let found = call(
        &state,
        Some(&sid),
        "think",
        json!({"query": "architect role mandate design", "filter": {"kind": "persona"}}),
    )
    .await;
    let results = found["results"].as_array().unwrap();
    assert!(!results.is_empty(), "persona retrieval");
    assert!(results.iter().all(|r| r["kind"] == "persona"));
}

#[tokio::test]
async fn maintenance_loop_candidates_judge_apply() {
    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    call(&state, None, "create_brain", json!({"name": "proj"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["proj"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // An unverified fact → re-ground candidate.
    let id = call(
        &state,
        Some(&sid),
        "learn",
        json!({
        "title": "flaky belief", "body": "unverified claim", "kind": "fact"}),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string();

    let cands = call(
        &state,
        None,
        "maintenance",
        json!({"brain": "proj", "task": "reground", "op": "candidates"}),
    )
    .await;
    let listed: Vec<&str> = cands["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert!(
        listed.contains(&id.as_str()),
        "unverified record is a reground candidate"
    );

    // Agent verdict: verification failed → apply decays confidence.
    let before = call(&state, None, "brain_status", json!({"brain": "proj"})).await;
    assert_eq!(before["live"], json!(1));
    call(
        &state,
        None,
        "maintenance",
        json!({
        "brain": "proj", "task": "reground", "op": "apply",
        "payload": {"failed": [id], "reason": "evidence did not reproduce"}}),
    )
    .await;

    // Decayed confidence is visible; journal carries the job actor.
    let sid2 = call(&state, None, "attach_brains", json!({"brains": ["proj"]})).await["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let seen = call(
        &state,
        Some(&sid2),
        "think",
        json!({"query": "flaky belief unverified", "include_stale": true}),
    )
    .await;
    let top = &seen["results"].as_array().unwrap()[0];
    assert!(
        top["confidence"].as_f64().unwrap() < 0.5,
        "decayed: {}",
        top["confidence"]
    );
}

/// §3 audit-brain writes: a maintenance run under the two-brain grant
/// `[target, maintenance-audit]` writes its target *and* journals a decision
/// into the audit brain whose `links` point back at the changed records — while
/// any third brain stays out of reach, and a record ref smuggled through
/// `evidence` (there is no `record` evidence type) is refused.
#[tokio::test]
async fn two_brain_token_writes_target_and_audit_but_not_a_third() {
    async fn scoped(
        state: &std::sync::Arc<AppState>,
        scope: &JobScope,
        name: &str,
        args: Value,
    ) -> (bool, Value) {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                         "params": {"name": name, "arguments": args}});
        let resp = dispatch_scoped(state, None, Some(scope), &req)
            .await
            .expect("response");
        let r = &resp["result"];
        (r["isError"] == json!(true), r["structuredContent"].clone())
    }

    let home = tempfile::tempdir().unwrap();
    let h = std::sync::Arc::new(brain_embed::hash_embed::HashEmbedder::new(64));
    let state = AppState::open_with_embedder(home.path(), h.clone(), h)
        .await
        .unwrap();
    for b in ["kb", "maintenance-audit", "other"] {
        call(&state, None, "create_brain", json!({"name": b})).await;
    }

    // Exactly what the scheduler mints per run (§3): target + audit brain.
    let scope = JobScope {
        job: "prune".into(),
        brains: vec!["kb".into(), "maintenance-audit".into()],
        expires_at: chrono::Utc::now() + chrono::Duration::minutes(15),
    };

    // Target write lands.
    let (err, kb_rec) = scoped(
        &state,
        &scope,
        "learn",
        json!({"title": "target write", "body": "b", "kind": "fact", "brain": "kb"}),
    )
    .await;
    assert!(!err, "target write under the grant");
    let kb_id = kb_rec["id"].as_str().unwrap().to_string();

    // Journal a decision into the audit brain, linking back to the changed
    // record — the exact shape audit_directive tells the runner to produce.
    let (err, audit_rec) = scoped(
        &state,
        &scope,
        "learn",
        json!({
        "brain": "maintenance-audit", "kind": "decision",
        "title": "prune on kb: pruned 1 record",
        "topics": ["maintenance/journal/prune"],
        "body": "1 candidate seen, 1 tombstoned; mechanism: below the prune floor.",
        "links": [{"rel": "requires", "to": format!("kb:{kb_id}")}]}),
    )
    .await;
    assert!(!err, "audit decision write: {audit_rec}");
    let audit_id = audit_rec["id"].as_str().unwrap();

    // The link parsed and resolves back to the target record.
    let (err, rec) = scoped(
        &state,
        &scope,
        "expand",
        json!({"id": format!("maintenance-audit:{audit_id}"), "view": "record"}),
    )
    .await;
    assert!(!err);
    assert_eq!(rec["links"][0]["to"], json!(format!("kb:{kb_id}")));
    assert_eq!(rec["links"][0]["rel"], json!("requires"));

    // A third brain is out of reach — the grant is exactly two brains.
    let (err, _) = scoped(
        &state,
        &scope,
        "learn",
        json!({"title": "leak", "body": "b", "kind": "fact", "brain": "other"}),
    )
    .await;
    assert!(err, "write outside the two-brain grant must be refused");

    // A record ref smuggled through evidence is refused (no `record` type).
    let (err, out) = scoped(
        &state,
        &scope,
        "learn",
        json!({
        "brain": "maintenance-audit", "kind": "decision", "title": "bad prov", "body": "b",
        "evidence": [{"type": "record", "ref": format!("kb:{kb_id}")}]}),
    )
    .await;
    assert!(err, "record-as-evidence must refuse; refs are links: {out}");
}
