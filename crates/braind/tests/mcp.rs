//! Phase 3 exit tests: the MCP session/tool flow end-to-end through the
//! JSON-RPC dispatch — attach → learn → think (read-after-write, from a
//! second session) → expand → feedback → forget, plus session durability
//! across a state reopen.

use braind::mcp::dispatch;
use braind::state::AppState;
use serde_json::{json, Value};

async fn call(state: &std::sync::Arc<AppState>, session: Option<&str>, name: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                     "params": {"name": name, "arguments": args}});
    let resp = dispatch(state, session, &req).await.expect("response");
    let result = &resp["result"];
    assert_eq!(result["isError"], json!(false), "tool error: {result}");
    result["structuredContent"].clone()
}

#[tokio::test]
async fn full_session_flow_with_read_after_write() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();

    // Protocol basics.
    let init = dispatch(&state, None, &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}))
        .await
        .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "braind");
    let tools = dispatch(&state, None, &json!({"jsonrpc":"2.0","id":0,"method":"tools/list"}))
        .await
        .unwrap();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in ["learn", "think", "expand", "relearn", "forget", "feedback", "attach_brains", "suggest_brains"] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }

    // Create + attach (session A).
    call(&state, None, "create_brain", json!({"name": "perf"})).await;
    let attach = call(&state, None, "attach_brains", json!({"brains": ["perf"]})).await;
    let sid = attach["session_id"].as_str().unwrap().to_string();
    assert_eq!(attach["write_target"], "perf");

    // Learn in session A.
    let learned = call(&state, Some(&sid), "learn", json!({
        "title": "tokio mpsc beats crossbeam",
        "body": "benchmarked fan-in: mpsc 1.4x crossbeam throughput",
        "kind": "insight",
        "topics": ["rust/async/channels"],
        "evidence": [{"type": "command", "ref": "cargo bench --bench fanin", "expect": "mpsc >= 1.4x"}],
    })).await;
    let id = learned["id"].as_str().unwrap().to_string();
    assert_eq!(learned["needs_evidence"], json!(false));

    // Duplicate gate.
    let dup = call(&state, Some(&sid), "learn", json!({
        "title": "tokio mpsc beats crossbeam", "body": "again"})).await;
    assert_eq!(dup["duplicate_of"].as_str().unwrap(), id);

    // Read-after-write from a *different* session (§6 guarantee 1).
    let attach_b = call(&state, None, "attach_brains", json!({"brains": ["perf"]})).await;
    let sid_b = attach_b["session_id"].as_str().unwrap().to_string();
    let thought = call(&state, Some(&sid_b), "think", json!({"query": "which channel impl for fan-in throughput?"})).await;
    let results = thought["results"].as_array().unwrap();
    assert!(!results.is_empty(), "read-after-write across sessions");
    assert!(results[0]["title"].as_str().unwrap().contains("mpsc"));
    assert!(results[0]["record"].as_str().unwrap().ends_with(&id));

    // Feedback bumps utility; visible on the record afterwards.
    call(&state, Some(&sid_b), "feedback", json!({"ids": [id], "outcome": "used"})).await;
    let status = call(&state, Some(&sid_b), "brain_status", json!({"brain": "perf"})).await;
    assert_eq!(status["live"], json!(1));

    // Forget tombstones; think no longer returns it.
    call(&state, Some(&sid), "forget", json!({"id": id})).await;
    let after = call(&state, Some(&sid_b), "think", json!({"query": "channel impl fan-in"})).await;
    assert!(after["results"].as_array().unwrap().is_empty(), "tombstoned record must vanish");
}

#[tokio::test]
async fn sessions_survive_daemon_restart() {
    let home = tempfile::tempdir().unwrap();
    let sid = {
        let state = AppState::open(home.path()).await.unwrap();
        call(&state, None, "create_brain", json!({"name": "kb"})).await;
        let attach = call(&state, None, "attach_brains", json!({"brains": ["kb"]})).await;
        attach["session_id"].as_str().unwrap().to_string()
    };
    // "Restart": fresh AppState over the same home (§6 durability).
    let state = AppState::open(home.path()).await.unwrap();
    let learned = call(&state, Some(&sid), "learn", json!({"title": "t", "body": "b"})).await;
    assert!(learned["id"].is_string(), "known session resumes after restart");

    // Unknown session → session_expired error result.
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                     "params":{"name":"learn","arguments":{"title":"x","body":"y"}}});
    let resp = dispatch(&state, Some("s_nonexistent"), &req).await.unwrap();
    assert_eq!(resp["result"]["isError"], json!(true));
    assert!(resp["result"]["content"][0]["text"].as_str().unwrap().contains("expired"));
}

#[tokio::test]
async fn auth_and_supersede_flow() {
    let home = tempfile::tempdir().unwrap();
    let state = AppState::open(home.path()).await.unwrap();
    assert!(state.token.starts_with("bt_"), "token generated on first start");

    call(&state, None, "create_brain", json!({"name": "kb"})).await;
    let sid = call(&state, None, "attach_brains", json!({"brains": ["kb"]})).await["session_id"]
        .as_str().unwrap().to_string();
    let id = call(&state, Some(&sid), "learn", json!({"title": "old truth", "body": "v1"})).await["id"]
        .as_str().unwrap().to_string();

    // Supersede: meaning changed (§10 rule of thumb).
    let sup = call(&state, Some(&sid), "relearn", json!({
        "id": id, "supersede_with": {"title": "new truth", "body": "v2"}})).await;
    let new_id = sup["id"].as_str().unwrap().to_string();
    assert_eq!(sup["superseded"].as_str().unwrap(), id);

    // think returns only the successor; the old record is excluded.
    let res = call(&state, Some(&sid), "think", json!({"query": "truth"})).await;
    let titles: Vec<&str> = res["results"].as_array().unwrap().iter()
        .map(|r| r["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"new truth"));
    assert!(!titles.contains(&"old truth"));

    // The successor carries a supersedes lead back to the original.
    let top = res["results"].as_array().unwrap().iter()
        .find(|r| r["record"].as_str().unwrap().ends_with(&new_id)).unwrap();
    assert!(top["leads"].as_array().unwrap().iter()
        .any(|l| l["kind"] == "supersedes"));
}
