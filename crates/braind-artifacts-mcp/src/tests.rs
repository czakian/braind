use super::{
    mcp,
    store::{clock, Config, Key, Store},
    web,
};
use axum::http::StatusCode;
use braind_artifacts_mcp::retention::expired;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
};
use ulid::Ulid;

const LIFE: u64 = 30 * 24 * 60 * 60 * 1000;
fn fixture() -> (tempfile::TempDir, Store) {
    let d = tempfile::tempdir().unwrap();
    let store = Store::at(
        d.path().join("files"),
        Config {
            origin: "https://preview.example.org".into(),
            port: 18781,
        },
    )
    .unwrap();
    (d, store)
}
fn file_at(store: &Store, created: u64, nonce: u128) -> (Key, std::path::PathBuf) {
    let key = Key::parse(&format!("{}-demo.html", Ulid::from_parts(created, nonce))).unwrap();
    let dir = store.root.join("days").join(&key.day);
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(&key.id);
    fs::write(&p, "payload").unwrap();
    (key, p)
}

#[test]
fn exact_epoch_boundaries() {
    for t in [
        0,
        1,
        LIFE - 1,
        LIFE,
        LIFE + 1,
        u64::MAX - LIFE - 1,
        u64::MAX - LIFE,
        u64::MAX,
    ] {
        for n in [
            0,
            t.saturating_sub(1),
            t,
            t.saturating_add(LIFE - 1),
            t.saturating_add(LIFE),
            t.saturating_add(LIFE + 1),
            u64::MAX,
        ] {
            assert_eq!(
                expired(t, n),
                u128::from(n) >= u128::from(t) + 2_592_000_000
            );
        }
    }
}

#[test]
fn sweep_keeps_younger_files_in_same_day_and_leaves_sources_untouched() {
    let (d, s) = fixture();
    let t = 1_798_532_162_000;
    let (a, p) = file_at(&s, t, 1);
    let (b, q) = file_at(&s, t + 1, 2);
    let (old_notes, new_notes) = (s.comments_path(&a), s.comments_path(&b));
    fs::write(&old_notes, "[]").unwrap();
    fs::write(&new_notes, "[]").unwrap();
    assert_eq!(a.day, b.day);
    let other = d.path().join("source");
    fs::write(&other, "original").unwrap();
    let link = p.with_file_name(format!("{}-link.txt", Ulid::from_parts(t, 3)));
    symlink(&other, &link).unwrap();
    assert_eq!(s.sweep(t + LIFE - 1).unwrap(), 0);
    assert!(old_notes.exists() && new_notes.exists());
    assert_eq!(s.sweep(t + LIFE).unwrap(), 1);
    assert!(!p.exists() && q.exists());
    assert!(!old_notes.exists() && new_notes.exists());
    let status = s.read(&a, t + LIFE, false).unwrap();
    assert_eq!(status["receipt"]["reason"], "expired");
    assert_eq!(status["receipt"]["absent"], true);
    assert!(!status.to_string().contains("demo.html"));
    assert!(!status.to_string().contains("payload"));
    assert_eq!(s.sweep(t + LIFE).unwrap(), 0);
    assert_eq!(s.sweep(t + LIFE + 1).unwrap(), 1);
    assert!(!new_notes.exists());
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(other).unwrap(), "original");
}

#[test]
fn media_ranges_include_the_final_byte_and_handle_empty_files() {
    let (_d, s) = fixture();
    let (key, path) = file_at(&s, clock().unwrap(), 3);
    let request = |range| web::serve(&s, "file", &key.id, Some(range), None).unwrap();
    let last = request("bytes=-2");
    assert_eq!(last.status(), 206);
    assert_eq!(last.headers()["content-range"], "bytes 5-6/7");
    assert_eq!(request("bytes=7-").status(), 416);
    fs::write(path, []).unwrap();
    assert_eq!(request("bytes=0-").status(), 200);
}

#[test]
fn startup_and_requests_purge_expired_files_even_after_outage() {
    let (_d, s) = fixture();
    for (n, route) in ["a", "file", "save"].iter().enumerate() {
        let (k, p) = file_at(&s, clock().unwrap() - LIFE, n as u128);
        assert_eq!(
            web::serve(&s, route, &k.id, None, None).unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert!(!p.exists());
        assert!(mcp::call(&s, "artifacts_update", &json!({"id":k.id,"text":"revive"})).is_err());
    }
    let (_, p) = file_at(&s, clock().unwrap() - LIFE - 1000, 4);
    assert_eq!(web::sweep(&s).unwrap(), 1);
    assert!(!p.parent().unwrap().exists());
}

#[test]
fn four_tools_preserve_deadline_and_remove_only_the_copy() {
    let (_d, s) = fixture();
    let list = mcp::respond(&s, json!({"id":0,"method":"tools/list"})).unwrap();
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 4);
    let a = mcp::call(
        &s,
        "artifacts_create",
        &json!({"name":"view.html","text":"hello"}),
    )
    .unwrap();
    let id = a["id"].as_str().unwrap();
    assert_eq!(a["url"], format!("https://preview.example.org/a/{id}"));
    let r = web::serve(&s, "file", id, None, None).unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("sandbox allow-scripts;"));
    let up = mcp::call(&s, "artifacts_update", &json!({"id":id,"text":"new"})).unwrap();
    assert_eq!(up["expires_at"], a["expires_at"]);
    assert_eq!(up["url"], a["url"]);
    assert_eq!(
        mcp::call(&s, "artifacts_read", &json!({"id":id,"include_text":true})).unwrap()["text"],
        "new"
    );
    let result = mcp::call(&s, "artifacts_delete", &json!({"id":id})).unwrap();
    assert_eq!(result["receipt"]["reason"], "manual");
    assert_eq!(
        result,
        mcp::call(&s, "artifacts_read", &json!({"id":id})).unwrap()
    );
    assert_eq!(web::serve(&s, "a", id, None, None).unwrap().status(), 404);
}

#[test]
fn invalid_inputs_never_publish_or_read_a_local_path() {
    let (d, s) = fixture();
    for bad in [
        "",
        ".",
        "../outside",
        "sub/file",
        "/etc/passwd",
        "evil<script>",
        "a\nb",
    ] {
        assert!(mcp::call(&s, "artifacts_create", &json!({"name":bad,"text":"x"})).is_err());
        assert!(mcp::call(&s, "artifacts_read", &json!({"id":bad})).is_err());
        assert!(s.staged(bad).is_err());
    }
    let copy = s.root.join("inbox/copy");
    symlink(d.path(), &copy).unwrap();
    assert!(s.staged("copy").is_err());
    fs::remove_file(&copy).unwrap();
    fs::write(&copy, [0, 255]).unwrap();
    let args = json!({"name":"binary.bin","staged_file":"copy"});
    let a = mcp::call(&s, "artifacts_create", &args).unwrap();
    assert_eq!(a["bytes"], 2);
    assert!(!copy.exists());
    assert!(mcp::call(
        &s,
        "artifacts_create",
        &json!({"name":"x.txt","text":"x","id":"fake"})
    )
    .is_err());
}

#[test]
fn sweep_removes_every_expired_artifact_whose_comments_go_with_it() {
    let (_d, s) = fixture();
    let t = 1_798_532_162_000;
    // Directory order is not specified, so create the two files of each
    // artifact in both orders.
    let files: Vec<_> = (0..64)
        .map(|n| {
            let key = Key::parse(&format!("{}-demo.html", Ulid::from_parts(t, n))).unwrap();
            let notes = s.comments_path(&key);
            fs::create_dir_all(notes.parent().unwrap()).unwrap();
            if n % 2 == 0 {
                fs::write(&notes, "[]").unwrap();
            }
            let (_, path) = file_at(&s, t, n);
            if n % 2 == 1 {
                fs::write(&notes, "[]").unwrap();
            }
            (path, notes)
        })
        .collect();
    assert_eq!(s.sweep(t + LIFE).unwrap(), 64);
    assert!(files
        .iter()
        .all(|(path, notes)| !path.exists() && !notes.exists()));
}

#[test]
fn sweep_continues_past_files_it_cannot_remove() {
    let (_d, s) = fixture();
    let day = 24 * 60 * 60 * 1000;
    let t = 1_798_532_162_000;
    let read_only = |path: &std::path::Path, on: bool| {
        let mode = if on { 0o500 } else { 0o700 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let mut removable = Vec::new();
    let mut blocked = Vec::new();
    for n in 0..16 {
        let (key, path) = file_at(&s, t + n * day, u128::from(n));
        if n % 2 == 0 {
            removable.push(path);
        } else {
            let dir = path.parent().unwrap().to_path_buf();
            fs::write(dir.join(".publishing-stale"), "").unwrap();
            read_only(&dir, true);
            blocked.push((key, dir));
        }
    }
    // A privileged user ignores directory permissions.
    let enforced = fs::write(blocked[0].1.join("probe"), "").is_err();
    let result = s.sweep(t + 16 * day + LIFE);
    for (_, dir) in &blocked {
        read_only(dir, false);
    }
    if !enforced {
        return;
    }
    assert!(result.is_err());
    assert!(removable.iter().all(|path| !path.exists()));
    assert_eq!(s.sweep(t + 16 * day + LIFE).unwrap(), 8);
}

#[tokio::test]
async fn server_starts_when_the_startup_sweep_fails() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (_d, mut s) = fixture();
    let days = s.root.join("days");
    fs::remove_dir(&days).unwrap();
    fs::write(&days, "not a directory").unwrap();
    assert!(web::sweep(&s).is_err());

    s.config.port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = ("127.0.0.1", s.config.port);
    let server = tokio::spawn(web::run(s));
    let mut stream = loop {
        match tokio::net::TcpStream::connect(address).await {
            Ok(stream) => break stream,
            Err(e) => {
                assert!(!server.is_finished(), "server exited: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }
    };
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    server.abort();
}
