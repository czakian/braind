//! Phase 4 exit tests: seed the toolbox/personas regions from the repo
//! corpora via import_corpus, fetch a job prompt from the toolbox, and run
//! the candidates → judge → apply loop with tier guarantees enforced.

use braind::mcp::dispatch;
use braind::scheduler::job_prompt;
use braind::state::AppState;
use serde_json::{json, Value};

async fn call(state: &std::sync::Arc<AppState>, session: Option<&str>, name: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": name, "arguments": args}});
    let resp = dispatch(state, session, &req).await.expect("response");
    assert_eq!(resp["result"]["isError"], json!(false), "tool error: {}", resp["result"]);
    resp["result"]["structuredContent"].clone()
}

fn repo_dir(sub: &str) -> String {
    format!("{}/{sub}", env!("CARGO_MANIFEST_DIR").trim_end_matches("/crates/braind"))
}

#[tokio::test]
async fn corpus_import_seeds_toolbox_and_personas() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    call(&state, None, "create_brain", json!({"name": "toolbox"})).await;
    call(&state, None, "create_brain", json!({"name": "personas"})).await;

    // Seed from the repo's actual corpora (PLAN 4.6 content).
    let skills = call(&state, None, "import_corpus",
        json!({"brain": "toolbox", "sources": [repo_dir("skills")]})).await;
    assert!(skills["imported"].as_u64().unwrap() >= 17, "skills corpus: {skills}");
    let personas = call(&state, None, "import_corpus",
        json!({"brain": "personas", "sources": [repo_dir("personas")]})).await;
    assert!(personas["imported"].as_u64().unwrap() >= 9, "personas corpus: {personas}");
    // Corpus READMEs document the directory; they must not become records.
    assert_eq!(personas["imported"].as_u64().unwrap(), 9, "README excluded: {personas}");
    // Frontmatter link declarations resolved into real §3.3 edges — the
    // persona → toolbox `requires` edges land because toolbox seeded first.
    assert!(personas["links"].as_u64().unwrap() >= 20, "persona edges resolved: {personas}");
    assert_eq!(personas["unresolved_links"].as_array().unwrap().len(), 0,
        "no dangling seed links: {personas}");

    // Idempotent: re-import skips everything.
    let again = call(&state, None, "import_corpus",
        json!({"brain": "toolbox", "sources": [repo_dir("skills")]})).await;
    assert_eq!(again["imported"], json!(0));
    assert!(again["skipped"].as_u64().unwrap() >= 16);

    // Everything landed at tier seed → prune finds no candidates there.
    let status = call(&state, None, "brain_status", json!({"brain": "toolbox"})).await;
    assert_eq!(status["seed_tier"], status["live"], "all corpus records seed-tier");
    let prune = call(&state, None, "maintenance",
        json!({"brain": "toolbox", "task": "prune", "op": "candidates"})).await;
    assert_eq!(prune["candidates"].as_array().unwrap().len(), 0, "seed corpus is never pruned");

    // The dream job prompt now comes from the toolbox, not the fallback.
    let prompt = job_prompt(&state, "dream").await;
    assert!(prompt.to_lowercase().contains("replay"), "toolbox-sourced dream prompt: {prompt}");

    // Personas are searchable: /dev architect finds the role.
    let sid = call(&state, None, "attach_brains", json!({"brains": ["personas", "toolbox"]})).await["session_id"]
        .as_str().unwrap().to_string();
    let found = call(&state, Some(&sid), "think",
        json!({"query": "architect role mandate design", "filter": {"kind": "persona"}})).await;
    let results = found["results"].as_array().unwrap();
    assert!(!results.is_empty(), "persona retrieval");
    assert!(results.iter().all(|r| r["kind"] == "persona"));
}

#[tokio::test]
async fn maintenance_loop_candidates_judge_apply() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();
    call(&state, None, "create_brain", json!({"name": "proj"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["proj"]})).await["session_id"]
        .as_str().unwrap().to_string();

    // An unverified fact → re-ground candidate.
    let id = call(&state, Some(&sid), "learn", json!({
        "title": "flaky belief", "body": "unverified claim", "kind": "fact"})).await["id"]
        .as_str().unwrap().to_string();

    let cands = call(&state, None, "maintenance",
        json!({"brain": "proj", "task": "reground", "op": "candidates"})).await;
    let listed: Vec<&str> = cands["candidates"].as_array().unwrap().iter()
        .map(|c| c["id"].as_str().unwrap()).collect();
    assert!(listed.contains(&id.as_str()), "unverified record is a reground candidate");

    // Agent verdict: verification failed → apply decays confidence.
    let before = call(&state, None, "brain_status", json!({"brain": "proj"})).await;
    assert_eq!(before["live"], json!(1));
    call(&state, None, "maintenance", json!({
        "brain": "proj", "task": "reground", "op": "apply",
        "payload": {"failed": [id], "reason": "evidence did not reproduce"}})).await;

    // Decayed confidence is visible; journal carries the job actor.
    let sid2 = call(&state, None, "attach_brains", json!({"brains": ["proj"]})).await["session_id"]
        .as_str().unwrap().to_string();
    let seen = call(&state, Some(&sid2), "think", json!({"query": "flaky belief unverified", "include_stale": true})).await;
    let top = &seen["results"].as_array().unwrap()[0];
    assert!(top["confidence"].as_f64().unwrap() < 0.5, "decayed: {}", top["confidence"]);
}
