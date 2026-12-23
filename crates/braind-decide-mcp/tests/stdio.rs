use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::tempdir;

#[test]
fn stdio_initialize_list_and_decide_fixture_round_trip() {
    let home = tempdir().unwrap();
    let coord = tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_braind-decide"))
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());

    let msgs = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"decide","arguments":{
            "profile":"fixture",
            "blocks":[{"kind":"prose","text":"hello"}],
            "questions":{"q":{"type":"boolean","instructions":"ok?"}}
        }}}),
    ];
    for m in msgs {
        writeln!(stdin, "{m}").unwrap();
    }
    drop(stdin);

    let replies: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
        .collect();
    let status = child.wait().unwrap();
    assert!(status.success());
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind-decide");
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "decide");
    assert_eq!(replies[2]["id"], 3);
}
