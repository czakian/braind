use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::tempdir;

/// Run one server process over `messages` and collect its replies.
fn exchange(home: &Path, coord: &Path, messages: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_braind-decide"))
        .env("BRAIND_HOME", home)
        .env("BRAIND_COORD_DIR", coord)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    for message in messages {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);

    let replies = stdout
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    assert!(child.wait().unwrap().success());
    replies
}

fn decide_call(id: u64, mut arguments: Value) -> Value {
    arguments["blocks"] = json!([{"kind":"prose","text":"hello"}]);
    arguments["questions"] = json!({"q":{"type":"boolean","instructions":"ok?"}});
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
           "params":{"name":"decide","arguments":arguments}})
}

/// The `isError` flag and decoded text body of a tool reply.
fn tool_body(reply: &Value) -> (bool, Value) {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("not a tool result: {reply}"));
    (
        reply["result"]["isError"].as_bool().unwrap(),
        serde_json::from_str(text).unwrap(),
    )
}

/// An `openai_compat` endpoint answering question `q`, and its request count.
fn mock_completions() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            seen.fetch_add(1, Ordering::SeqCst);
            let content = r#"{"answers":{"q":{"probability":0.9}}}"#;
            let body = json!({"choices":[{"message":{"content":content}}]}).to_string();
            write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (endpoint, requests)
}

#[test]
fn stdio_initialize_list_and_decide_fixture_round_trip() {
    let home = tempdir().unwrap();
    let coord = tempdir().unwrap();
    let replies = exchange(
        home.path(),
        coord.path(),
        &[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            decide_call(3, json!({"profile":"fixture"})),
        ],
    );
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind-decide");
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "decide");
    assert_eq!(replies[2]["id"], 3);

    let (failed, body) = tool_body(&replies[2]);
    assert!(!failed, "{body}");
    assert_eq!(body["provider"], "fixture");
    assert_eq!(body["calibration"], "deterministic_fixture");
    assert_eq!(
        body["answers"]["q"],
        json!({"type":"boolean","probability":0.75,"answer":true,"confidence":0.75})
    );
}

#[test]
fn decide_compares_profiles_and_reports_bad_selections() {
    let home = tempdir().unwrap();
    let coord = tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[decide.providers.second]\nkind = \"fixture\"\n",
    )
    .unwrap();
    let replies = exchange(
        home.path(),
        coord.path(),
        &[
            decide_call(1, json!({"profiles":["fixture","second"]})),
            decide_call(2, json!({"profile":"fixture","profiles":["second"]})),
            decide_call(3, json!({"profile":"nope"})),
        ],
    );
    assert_eq!(replies.len(), 3);

    let (failed, body) = tool_body(&replies[0]);
    assert!(!failed, "{body}");
    assert_eq!(body["profile_order"], json!(["fixture", "second"]));
    for name in ["fixture", "second"] {
        assert_eq!(body["results"][name]["provider"], name);
        assert_eq!(body["results"][name]["answers"]["q"]["answer"], true);
    }
    assert_eq!(body["comparisons"]["q"]["unanimous"], true);
    assert_eq!(body["summary"]["profiles_compared"], 2);
    assert_eq!(
        body["summary"]["shared_backends"],
        json!([["fixture", "second"]])
    );

    for (reply, expected) in [
        (&replies[1], "not both"),
        (&replies[2], "unknown decision provider \"nope\""),
    ] {
        let (failed, body) = tool_body(reply);
        assert!(failed, "{body}");
        assert!(body["error"].as_str().unwrap().contains(expected), "{body}");
    }
}

#[test]
fn request_cap_is_shared_by_separate_server_processes() {
    let home = tempdir().unwrap();
    let coord = tempdir().unwrap();
    let (endpoint, requests) = mock_completions();
    std::fs::write(
        home.path().join("config.toml"),
        format!(
            "[decide.providers.local]\nkind = \"openai_compat\"\n\
             endpoint = \"{endpoint}\"\nbudget = {{ max_rpd = 1 }}\n"
        ),
    )
    .unwrap();

    let call = [decide_call(1, json!({"profile":"local"}))];
    let (first_failed, first) = tool_body(&exchange(home.path(), coord.path(), &call)[0]);
    assert!(!first_failed, "{first}");
    let (second_failed, second) = tool_body(&exchange(home.path(), coord.path(), &call)[0]);
    assert!(second_failed, "a second process was admitted: {second}");
    assert!(
        second["error"].as_str().unwrap().contains("RPD cap"),
        "{second}"
    );
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}
