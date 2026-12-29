//! Exercise the installed protocol, HTTP handlers and cleanup using one private home.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use ulid::Ulid;
const BIN: &str = env!("CARGO_BIN_EXE_braind-artifacts");
const LIFE: u64 = 30 * 86_400_000;

struct Service(Child);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn get(port: u16, method: &str, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut body = String::new();
    s.read_to_string(&mut body).unwrap();
    body
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
#[ignore = "waits for one real 30-second sweep"]
fn unattended_cleanup_without_an_http_request() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    fs::write(
        home.join("artifacts.json"),
        json!({"origin":format!("http://127.0.0.1:{port}"),"port":port}).to_string(),
    )
    .unwrap();
    let created = now() - LIFE + 5000;
    let day = chrono::DateTime::from_timestamp_millis(created as i64)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    let folder = home.join("artifacts/days").join(day);
    fs::create_dir_all(&folder).unwrap();
    let id = format!("{}-timer.txt", Ulid::from_parts(created, 111));
    let file = folder.join(&id);
    let notes = folder.join(format!(".comments-{id}"));
    fs::write(&notes, "[]").unwrap();
    fs::write(&file, "sample").unwrap();
    let _server = Service(
        Command::new(BIN)
            .env("BRAIND_HOME", home)
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    assert!(get_after_start(port, &format!("/file/{id}")).ends_with("sample"));
    while now() < created + LIFE {
        assert!(file.exists());
        sleep(Duration::from_millis(100));
    }
    let deadline = Instant::now() + Duration::from_secs(36);
    while file.exists() && Instant::now() < deadline {
        sleep(Duration::from_millis(200));
    }
    assert!(!file.exists());
    assert!(!notes.exists());
    assert_eq!(
        fs::read_dir(home.join("artifacts/receipts"))
            .unwrap()
            .count(),
        1
    );
    assert!(get(port, "GET", &format!("/file/{id}")).starts_with("HTTP/1.1 404"));
}

fn get_after_start(port: u16, path: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(4);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    get(port, "GET", path)
}

#[test]
fn real_server_round_trip_and_startup_purge() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    fs::write(
        home.join("artifacts.json"),
        json!({"origin":format!("http://127.0.0.1:{port}"),"port":port}).to_string(),
    )
    .unwrap();
    let mut mcp = Command::new(BIN)
        .env("BRAIND_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    let mut output = BufReader::new(mcp.stdout.take().unwrap());
    let mut call = |name: &str, args: Value| {
        writeln!(input,"{}",json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":name,"arguments":args}})).unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let data: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(data["result"]["isError"], false, "{data}");
        data["result"]["structuredContent"].clone()
    };
    let artifact = call(
        "artifacts_create",
        json!({"name":"demo.html","text":"<b>before</b>"}),
    );
    let id = artifact["id"].as_str().unwrap();

    // Files with old IDs and brand new filesystem timestamps. Never alter the OS clock.
    let old = now() - LIFE;
    let day = chrono::DateTime::from_timestamp_millis(old as i64)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    let folder = home.join("artifacts/days").join(day);
    fs::create_dir_all(&folder).unwrap();
    let expired = format!("{}-old.txt", Ulid::from_parts(old, 73));
    fs::write(folder.join(&expired), "retired").unwrap();
    let mut server = Service(
        Command::new(BIN)
            .env("BRAIND_HOME", home)
            .arg("serve")
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline);
        sleep(Duration::from_millis(10));
    }
    assert!(get(port, "GET", "/").contains("Temporary artifacts"));
    assert!(!folder.join(&expired).exists());
    assert_eq!(
        call("artifacts_read", json!({"id":expired}))["receipt"]["reason"],
        "expired"
    );
    let wrapper = get(port, "GET", &format!("/a/{id}"));
    assert!(wrapper.contains("Expires") && wrapper.contains("sandbox=\"allow-scripts\""));
    let path = format!("/file/{id}");
    assert!(get(port, "GET", &path).ends_with("<b>before</b>"));
    assert!(get(port, "HEAD", &path).contains("cache-control: private, no-store"));
    for method in ["PUT", "POST", "DELETE"] {
        assert!(get(port, method, &path).starts_with("HTTP/1.1 405"));
    }
    call("artifacts_update", json!({"id":id,"text":"after"}));
    assert!(get(port, "GET", &path).ends_with("after"));
    assert_eq!(
        call("artifacts_delete", json!({"id":id}))["receipt"]["absent"],
        true
    );
    assert!(get(port, "GET", &path).starts_with("HTTP/1.1 404"));
    drop(input);
    assert!(mcp.wait().unwrap().success());
}
