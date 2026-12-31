//! `braind backup` against a real git remote and a local rclone store: what
//! it archives restores, what did not change is not archived again, and no
//! failure passes for success.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::backup::{BackupOptions, backup};
use braind::config::Config;
use braind::state::AppState;
use serde_json::{Value, json};

/// Whether git, git-lfs, rclone, tar and zstd are here. A missing one fails
/// the test, which would otherwise pass without having run;
/// `BRAIND_ALLOW_MISSING_TEST_TOOLS=1` accepts the gap and skips it instead.
fn tools() -> bool {
    for tool in ["git", "git-lfs", "rclone", "tar", "zstd"] {
        if Command::new(tool).arg("--version").output().is_err() {
            assert!(
                std::env::var_os("BRAIND_ALLOW_MISSING_TEST_TOOLS").is_some(),
                "this test needs {tool}; set BRAIND_ALLOW_MISSING_TEST_TOOLS=1 to skip it"
            );
            return false;
        }
    }
    true
}

fn sh(dir: &Path, script: &str) -> String {
    let out = Command::new("bash")
        .args(["-euo", "pipefail", "-c", script])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{script}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Rig {
    dir: tempfile::TempDir,
    options: BackupOptions,
}

impl Rig {
    fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        sh(
            dir.path(),
            r#"git init -q --bare origin.git
               git init -q -b backup repo && cd repo
               git config user.name t && git config user.email t@example.com
               git lfs install --local >/dev/null
               git remote add origin ../origin.git
               echo 'snapshots/**/*.tar.zst filter=lfs diff=lfs merge=lfs -text' > .gitattributes
               git add .gitattributes && git commit -qm start && git push -q origin backup
               git init -q --bare ../store.git"#,
        );
        let options = BackupOptions {
            repo: dir.path().join("repo"),
            store: dir.path().join("store.git").display().to_string(),
        };
        Rig { dir, options }
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn open(&self, home: &Path) -> Arc<AppState> {
        let mut c = Config::default();
        c.origin.user = Some("tester".into());
        c.origin.host = Some("testhost".into());
        let e = Arc::new(HashEmbedder::new(64));
        AppState::open(BraindHome::new(home), c, e.clone(), e).unwrap()
    }
    fn backup(&self) -> Result<braind::backup::BackupReport, String> {
        backup(&BraindHome::new(self.home()), &self.options)
    }
    fn origin(&self, args: &str) -> String {
        sh(&self.dir.path().join("origin.git"), &format!("git {args}"))
    }
    fn status(&self) -> Value {
        serde_json::from_str(&self.origin("show status:status.json")).unwrap()
    }
}

async fn call(s: &AppState, tool: &str, args: Value) -> Value {
    braind::tools::dispatch(s, "bk", tool, args).await.unwrap()
}

async fn learn(s: &AppState, brain: &str, title: &str) -> String {
    let r = call(
        s,
        "learn",
        json!({"brain": brain, "title": title, "kind": "fact", "body": format!("{title} body"),
               "evidence": [{"type": "url", "ref": "https://example.com/a"}]}),
    )
    .await;
    r["ref"].as_str().unwrap_or_else(|| panic!("{r}")).into()
}

async fn two_brains(rig: &Rig) -> (Arc<AppState>, String) {
    let s = rig.open(&rig.home());
    for brain in ["cad", "cad/gears"] {
        call(
            &s,
            "attach",
            json!({"brains": [brain], "create": true, "description": "fixture"}),
        )
        .await;
    }
    let r = learn(&s, "cad", "shim thickness").await;
    learn(&s, "cad/gears", "panel gap").await;
    (s, r)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_and_the_store_restore_a_brain_backed_up_beside_the_daemon() {
    if !tools() {
        return;
    }
    let rig = Rig::new();
    // The daemon keeps running throughout.
    let (_daemon, record) = two_brains(&rig).await;
    let report = rig.backup().unwrap();
    assert_eq!(report.archived, ["cad", "cad/gears"], "{report:?}");
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(rig.origin("rev-parse backup"), report.commit);
    assert_eq!(rig.status()["ok"], true);
    // Git holds pointers; the archives are in the store.
    let pointer = rig.origin("show backup:snapshots/cad/gears.tar.zst");
    assert!(pointer.starts_with("version https://git-lfs"), "{pointer}");

    let restored = rig.dir.path().join("restored");
    sh(
        rig.dir.path(),
        r#"GIT_LFS_SKIP_SMUDGE=1 git clone -q -b backup origin.git clone && cd clone
           git config lfs.url "file://$(realpath ../store.git)" && git lfs pull
           for b in cad cad/gears; do
             mkdir -p ../restored/brains/$b
             tar -xf snapshots/$b.tar.zst -C ../restored/brains/$b
           done"#,
    );
    let s = rig.open(&restored);
    let found = call(&s, "think", json!({"ref": record, "view": "record"})).await;
    assert!(found.to_string().contains("shim thickness body"), "{found}");
    let hit = call(
        &s,
        "think",
        json!({"query": "panel gap", "brains": ["cad/gears"]}),
    )
    .await;
    assert_eq!(hit["results"][0]["title"], "panel gap", "{hit}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_changed_is_archived_and_nothing_new_commits_nothing() {
    if !tools() {
        return;
    }
    let rig = Rig::new();
    let (s, _) = two_brains(&rig).await;
    let first = rig.backup().unwrap();

    let idle = rig.backup().unwrap();
    assert!(idle.archived.is_empty(), "{idle:?}");
    assert_eq!((idle.unchanged, &idle.commit), (2, &first.commit));
    assert_eq!(rig.origin("rev-list --count backup"), "2");
    // Quiet is still reported, so silence means the backup did not run.
    assert_eq!(rig.status()["ok"], true);
    assert_eq!(rig.origin("rev-list --count status"), "1");

    learn(&s, "cad", "torque table").await;
    let next = rig.backup().unwrap();
    assert_eq!(next.archived, ["cad"], "{next:?}");
    assert_eq!(rig.origin("rev-list --count backup"), "3");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_fails_publishes_no_commit_and_the_next_run_catches_up() {
    if !tools() {
        return;
    }
    let mut rig = Rig::new();
    let (_s, _) = two_brains(&rig).await;
    let good = rig.options.store.clone();
    let start = rig.origin("rev-parse backup");

    // A file where the store's directory should be.
    let blocked = rig.dir.path().join("blocked");
    std::fs::write(&blocked, "x").unwrap();
    rig.options.store = blocked.display().to_string();
    let error = rig.backup().unwrap_err();
    assert!(error.contains("storing archives"), "{error}");
    assert_eq!(rig.origin("rev-parse backup"), start, "pushed anyway");
    let status = rig.status();
    assert_eq!(status["ok"], false);
    assert!(
        status["error"].as_str().unwrap().contains("rclone"),
        "{status}"
    );

    // Nothing changed since, yet the unpublished commit goes out.
    rig.options.store = good;
    let report = rig.backup().unwrap();
    assert_eq!(report.unchanged, 2, "{report:?}");
    assert_eq!(rig.origin("rev-parse backup"), report.commit);
    assert_ne!(report.commit, start);
    assert_eq!(rig.status()["ok"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_unreadable_brain_is_named_and_an_empty_home_drops_nothing() {
    if !tools() {
        return;
    }
    let rig = Rig::new();
    let (s, _) = two_brains(&rig).await;
    rig.backup().unwrap();
    drop(s);

    let brain = rig.home().join("brains/cad/gears");
    std::fs::create_dir(brain.join("knowledge.lance.reembed-old")).unwrap();
    let report = rig.backup().unwrap();
    assert_eq!(report.failed.keys().collect::<Vec<_>>(), ["cad/gears"]);
    assert!(report.removed.is_empty(), "{report:?}");
    assert_eq!(rig.status()["ok"], false);

    std::fs::rename(rig.home().join("brains"), rig.home().join("elsewhere")).unwrap();
    let error = rig.backup().unwrap_err();
    assert!(error.contains("no brains"), "{error}");
    let kept = rig.origin("ls-tree -r --name-only backup");
    assert!(kept.contains("snapshots/cad/gears.tar.zst"), "{kept}");
}
