//! `braind connect` (the stdio bridge) against a real loopback daemon: a
//! client's messages ride one transport session of its own; notifications
//! get no reply; a bad line or a down daemon gets a JSON-RPC error, never
//! a hang.

use std::path::Path;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::bridge::bridge;
use braind::client::McpClient;
use braind::config::Config;
use braind::state::AppState;
use serde_json::{json, Value};

const TOKEN: &str = "test-token";

/// A daemon on an ephemeral loopback port; the config a client of it reads.
async fn daemon(home: &Path) -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home), config.clone(), e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.daemon.bind = "127.0.0.1".into();
    config.daemon.port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, braind::mcp::router(state, TOKEN.into()))
            .await
            .unwrap()
    });
    std::fs::write(home.join("token"), format!("{TOKEN}\n")).unwrap();
    config
}

fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn call(id: u64, tool: &str, args: Value) -> String {
    request(id, "tools/call", json!({ "name": tool, "arguments": args }))
}

/// Run one bridge over `lines`; its replies, one JSON value per line.
async fn run(home: &Path, config: &Config, lines: &[String]) -> Vec<Value> {
    let mut client = McpClient::for_home(home, config).unwrap();
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    bridge(&mut client, input.as_bytes(), &mut out)
        .await
        .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn tool_body(reply: &Value) -> (Value, bool) {
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    (
        serde_json::from_str(text).unwrap(),
        reply["result"]["isError"].as_bool().unwrap(),
    )
}

#[tokio::test]
async fn a_bridged_client_gets_a_session_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    let init = request(
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" } }),
    );
    let initialized =
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string();
    let replies = run(
        home.path(),
        &config,
        &[
            init.clone(),
            initialized.clone(),
            request(2, "tools/list", json!({})),
            call(
                3,
                "attach",
                json!({ "brains": ["notes"], "create": true, "write": "notes",
                        "description": "bridge test notes" }),
            ),
            // No `brain`: lands only if the session's write target carried.
            call(
                4,
                "learn",
                json!({ "title": "bridge carries the session", "kind": "fact",
                        "body": "the stdio bridge keeps the daemon-assigned session" }),
            ),
            "not json".into(),
        ],
    )
    .await;
    let ids: Vec<&Value> = replies.iter().map(|r| &r["id"]).collect();
    assert_eq!(
        ids,
        [&json!(1), &json!(2), &json!(3), &json!(4), &Value::Null]
    );
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
    assert!(replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "think"));
    assert!(!tool_body(&replies[2]).1, "attach: {}", replies[2]);
    assert!(!tool_body(&replies[3]).1, "learn: {}", replies[3]);
    assert_eq!(replies[4]["error"]["code"], -32700);

    // A second bridge is a second session: no write target, so the same
    // learn is refused.
    let replies = run(
        home.path(),
        &config,
        &[
            init,
            initialized,
            call(
                2,
                "learn",
                json!({ "title": "other", "kind": "fact", "body": "x" }),
            ),
        ],
    )
    .await;
    let (body, is_error) = tool_body(&replies[1]);
    assert!(is_error, "a fresh session has no write target: {body}");
}

#[tokio::test]
async fn a_down_daemon_is_an_error_reply_not_a_hang() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("token"), TOKEN).unwrap();
    let mut config = Config::default();
    // A port nothing listens on: bind one, then let it go.
    config.daemon.port = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    config.daemon.bind = "127.0.0.1".into();
    let replies = run(
        home.path(),
        &config,
        &[
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
            request(7, "tools/list", json!({})),
        ],
    )
    .await;
    assert_eq!(replies.len(), 1, "the notification gets no reply");
    assert_eq!(replies[0]["id"], 7);
    let msg = replies[0]["error"]["message"].as_str().unwrap();
    assert!(msg.contains("cannot reach the daemon"), "{msg}");
}
