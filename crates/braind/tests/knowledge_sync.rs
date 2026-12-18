//! knowledge-sync export: layout, determinism, tombstone, transcript exclusion.
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::knowledge_sync::export_brain_at;
use braind::state::AppState;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn state(home: &Path) -> Arc<AppState> {
    let mut c = Config::default();
    c.origin.user = Some("tester".into());
    c.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), c, e.clone(), e).unwrap()
}
async fn call(s: &AppState, t: &str, a: Value) -> Value {
    braind::tools::dispatch(s, "ks", t, a).await.unwrap()
}
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((
                    p.strip_prefix(base).unwrap().to_string_lossy().into(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[tokio::test]
async fn export_layout_determinism_tombstone_transcript() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let dead_ref;
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({"brains":["ksbrain"],"create":true,"write":"ksbrain","description":"fixture"}),
        )
        .await;
        let a = call(&s, "learn", json!({"title":"alpha note","kind":"fact","body":"alpha body","topics":["ops/cache"],"evidence":[{"type":"url","ref":"https://example.com/a"}]})).await;
        assert!(a.get("ref").is_some(), "{a}");
        call(&s, "learn", json!({"title":"secret transcript note","kind":"fact","body":"should not export","topics":["ops"],"evidence":[{"type":"transcript","ref":"session-1"}]})).await;
        let d = call(&s, "learn", json!({"title":"doomed note","kind":"fact","body":"to be forgotten","topics":["ops"],"evidence":[{"type":"url","ref":"https://example.com/d"}]})).await;
        dead_ref = d["ref"].as_str().unwrap().to_string();
        call(
            &s,
            "forget",
            json!({"ref":dead_ref,"reason":"test tombstone"}),
        )
        .await;
    }
    let name = brain_core::BrainName::parse("ksbrain").unwrap();
    let bh = BraindHome::new(home.path());
    let r1 = export_brain_at(&bh, &name, out.path()).await.unwrap();
    assert_eq!(r1.records, 1, "{r1:?}");
    assert_eq!(r1.tombstones, 1, "{r1:?}");
    assert_eq!(r1.excluded_transcript, 1, "{r1:?}");
    let base = out.path().join("brains/ksbrain");
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(base.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["audience"], "repo");
    assert_eq!(manifest["brain"], "ksbrain");
    assert_eq!(manifest["schema"], "knowledge-sync/1");
    let recs: Vec<_> = std::fs::read_dir(base.join("records")).unwrap().collect();
    assert_eq!(recs.len(), 1);
    let rec_path = recs[0].as_ref().unwrap().path();
    // filename is ULID
    let stem = rec_path.file_stem().unwrap().to_string_lossy().to_string();
    ulid::Ulid::from_string(&stem).unwrap();
    let rec: Value = serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!(rec["title"], "alpha note");
    assert!(base.join("markdown/INDEX.md").exists());
    assert_eq!(
        std::fs::read_dir(base.join("tombstones")).unwrap().count(),
        1
    );
    // transcript body nowhere in output
    let snap1 = snapshot(out.path());
    assert!(!snap1
        .iter()
        .any(|(_, b)| String::from_utf8_lossy(b).contains("should not export")));
    // determinism / idempotence: second run byte-identical
    let r2 = export_brain_at(&bh, &name, out.path()).await.unwrap();
    assert_eq!(r1.files, r2.files);
    assert_eq!(snap1, snapshot(out.path()));
}

#[tokio::test]
async fn export_preserves_peer_files_and_refuses_peer_tombstone_resurrection() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let live_ref;
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({"brains":["ksbrain"],"create":true,"write":"ksbrain","description":"fixture"}),
        )
        .await;
        let a = call(&s, "learn", json!({"title":"alpha note","kind":"fact","body":"alpha body","topics":["ops"],"evidence":[{"type":"url","ref":"https://example.com/a"}]})).await;
        live_ref = a["ref"].as_str().unwrap().to_string();
    }
    let live_id = live_ref.rsplit(':').next().unwrap().to_string();
    let name = brain_core::BrainName::parse("ksbrain").unwrap();
    let bh = BraindHome::new(home.path());
    export_brain_at(&bh, &name, out.path()).await.unwrap();
    let base = out.path().join("brains/ksbrain");
    // Peer-owned record + tombstone + markdown (same brain name, not local).
    let peer_rec = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    std::fs::write(
        base.join(format!("records/{peer_rec}.json")),
        serde_json::to_string_pretty(&json!({"brain":"ksbrain","id":peer_rec,"title":"peer"}))
            .unwrap(),
    )
    .unwrap();
    let peer_tomb = "01ARZ3NDEKTSV4RRFFQ69G5FBW";
    std::fs::write(
        base.join(format!("tombstones/{peer_tomb}.json")),
        serde_json::to_string_pretty(&json!({"brain":"ksbrain","id":peer_tomb,"tombstone":true}))
            .unwrap(),
    )
    .unwrap();
    std::fs::write(base.join("markdown/peer.md"), "# peer\n").unwrap();
    export_brain_at(&bh, &name, out.path()).await.unwrap();
    assert!(
        base.join(format!("records/{peer_rec}.json")).exists(),
        "peer record must survive"
    );
    assert!(
        base.join(format!("tombstones/{peer_tomb}.json")).exists(),
        "peer tombstone must survive (monotonic)"
    );
    assert!(
        base.join("markdown/peer.md").exists(),
        "peer markdown must survive"
    );
    // Peer tombstone for a locally-live id: export must refuse, not resurrect.
    std::fs::write(
        base.join(format!("tombstones/{live_id}.json")),
        serde_json::to_string_pretty(&json!({"brain":"ksbrain","id":live_id,"tombstone":true}))
            .unwrap(),
    )
    .unwrap();
    let err = export_brain_at(&bh, &name, out.path()).await.unwrap_err();
    assert!(err.contains(&live_id), "{err}");
    assert!(base.join(format!("tombstones/{live_id}.json")).exists());
}

#[tokio::test]
async fn export_refuses_nonempty_out_without_manifest() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    {
        let s = state(home.path());
        call(
            &s,
            "attach",
            json!({"brains":["ksbrain"],"create":true,"write":"ksbrain","description":"fixture"}),
        )
        .await;
        call(&s, "learn", json!({"title":"alpha note","kind":"fact","body":"alpha body","topics":["ops"],"evidence":[{"type":"url","ref":"https://example.com/a"}]})).await;
    }
    let base = out.path().join("brains/ksbrain");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("stray.txt"), "hand written").unwrap();
    let err = export_brain_at(
        &BraindHome::new(home.path()),
        &brain_core::BrainName::parse("ksbrain").unwrap(),
        out.path(),
    )
    .await
    .unwrap_err();
    assert!(err.contains("manifest.json"), "{err}");
    assert_eq!(
        std::fs::read_to_string(base.join("stray.txt")).unwrap(),
        "hand written"
    );
}

#[test]
fn cli_strictness_rejects_positional_single_dash_duplicate_and_add_brain() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_knowledge-sync");
    let run = |args: &[&str]| {
        std::process::Command::new(bin)
            .args(args)
            .env("BRAIND_HOME", home.path())
            .output()
            .unwrap()
    };
    for args in [
        vec!["export", "foo"],
        vec!["export", "-b", "foo"],
        vec!["export", "--brain=foo"],
        vec!["export", "--brain", "a", "--brain", "b"],
        vec!["export", "--out", "/tmp/a", "--out", "/tmp/b"],
        vec!["add", "foo", "--brain", "bar"],
        vec!["add"],
        vec!["export", "nope", "--out", out.path().to_str().unwrap()],
    ] {
        let o = run(&args);
        assert_eq!(
            o.status.code(),
            Some(2),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    // No silent export_all side effect from the rejected positional form.
    assert!(!out.path().join("brains").exists());
    let help = run(&["export", "--help"]);
    assert_eq!(help.status.code(), Some(0), "{help:?}");
}

#[tokio::test]
async fn export_missing_brain_refuses() {
    let home = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let err = export_brain_at(
        &BraindHome::new(home.path()),
        &brain_core::BrainName::parse("nope").unwrap(),
        out.path(),
    )
    .await
    .unwrap_err();
    assert!(err.contains("nope"), "{err}");
}
