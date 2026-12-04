//! `braind install codex` stage 1 (skills + agent): the digest-manifest
//! install/reinstall/uninstall contract, driven through the real binary
//! against scratch homes. Ported from the retained stage-1 cases of
//! clients/codex/hooks/tests/test_install_hooks.sh; no test touches the
//! real ~/.codex (HOME is a scratch dir too, and asserted to be).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use sha2::{Digest, Sha256};

const SKILLS: [&str; 9] = [
    "attach",
    "create-brain",
    "create-skill",
    "detach",
    "discover",
    "forget",
    "learn",
    "relearn",
    "scheme",
];
const MANIFEST: &str = ".braind-codex-manifest.json";

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The shipped payload read from the checkout: `(rel, bytes)`.
fn payload() -> Vec<(String, Vec<u8>)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/codex");
    let mut v: Vec<(String, Vec<u8>)> = SKILLS
        .iter()
        .map(|s| {
            (
                format!("skills/{s}/SKILL.md"),
                fs::read(root.join(format!("skills/{s}/SKILL.md"))).unwrap(),
            )
        })
        .collect();
    v.push((
        "agents/braind-agent.toml".into(),
        fs::read(root.join("agents/braind-agent.toml")).unwrap(),
    ));
    v
}

struct Scratch {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        // Never the operator's real home.
        assert_ne!(Some(root.as_os_str()), std::env::var_os("HOME").as_deref());
        Scratch { _dir: dir, root }
    }
    /// The CODEX_HOME under test (not created).
    fn home(&self) -> PathBuf {
        self.root.join("codex")
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_braind"));
        c.env("HOME", self.root.join("fake-home"))
            .env("CODEX_HOME", self.home())
            .env_remove("BRAIND_HOME");
        c
    }
    fn install(&self, args: &[&str]) -> Output {
        self.cmd()
            .arg("install")
            .arg("codex")
            .args(args)
            .output()
            .unwrap()
    }
}

fn ok(o: &Output) {
    assert!(
        o.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Hash of every path and byte under `dir` (sorted), `None` when absent.
fn tree_hash(dir: &Path) -> Option<String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            out.push(p.clone());
            if p.is_dir() {
                walk(&p, out);
            }
        }
    }
    if !dir.exists() {
        return None;
    }
    let mut paths = Vec::new();
    walk(dir, &mut paths);
    paths.sort();
    let mut h = Sha256::new();
    for p in paths {
        h.update(p.strip_prefix(dir).unwrap().to_string_lossy().as_bytes());
        if p.is_file() {
            h.update(fs::read(&p).unwrap());
        }
    }
    Some(format!("{:x}", h.finalize()))
}

fn manifest(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join(MANIFEST)).unwrap()).unwrap()
}

#[test]
fn fresh_install_writes_ten_files_and_a_live_shaped_manifest() {
    let s = Scratch::new();
    ok(&s.install(&[]));
    let m = manifest(&s.home());
    let obj = m.as_object().unwrap();
    assert_eq!(
        obj.keys().collect::<Vec<_>>(),
        ["files"],
        "schema is {{files}} only"
    );
    let files = obj["files"].as_object().unwrap();
    let payload = payload();
    assert_eq!(payload.len(), 10);
    assert_eq!(files.len(), 10);
    for (rel, bytes) in &payload {
        assert_eq!(&fs::read(s.home().join(rel)).unwrap(), bytes, "{rel}");
        assert_eq!(files[rel].as_str().unwrap(), sha(bytes), "digest of {rel}");
    }
    assert!(
        !s.home().join("hooks.json").exists(),
        "stage 1 writes no hooks.json"
    );
    assert!(s.home().join(".braind-install.lock").exists());
}

#[test]
fn reinstall_changes_no_bytes_and_no_mtimes() {
    let s = Scratch::new();
    ok(&s.install(&[]));
    let mtimes = |h: &Path| -> Vec<_> {
        let mut v: Vec<_> = payload()
            .iter()
            .map(|(r, _)| r.clone())
            .chain([MANIFEST.to_string()])
            .map(|r| fs::metadata(h.join(&r)).unwrap().modified().unwrap())
            .collect();
        v.sort();
        v
    };
    let before_tree = tree_hash(&s.home());
    let before = mtimes(&s.home());
    std::thread::sleep(std::time::Duration::from_millis(20));
    ok(&s.install(&[]));
    assert_eq!(tree_hash(&s.home()), before_tree);
    assert_eq!(mtimes(&s.home()), before, "no file was rewritten");
}

#[test]
fn edited_skill_is_refused_and_force_backs_up_once() {
    let s = Scratch::new();
    ok(&s.install(&[]));
    let learn = s.home().join("skills/learn/SKILL.md");
    let bak = s.home().join("skills/learn/SKILL.md.bak-braind");
    let shipped = fs::read(&learn).unwrap();

    fs::write(&learn, b"user edit one\n").unwrap();
    let o = s.install(&[]);
    assert!(!o.status.success(), "an edited destination refuses");
    assert!(
        text(&o).contains("skills/learn/SKILL.md"),
        "names the file: {}",
        text(&o)
    );
    assert_eq!(
        fs::read(&learn).unwrap(),
        b"user edit one\n",
        "edit preserved"
    );
    assert!(!bak.exists());

    ok(&s.install(&["--force"]));
    assert_eq!(fs::read(&learn).unwrap(), shipped, "--force replaced it");
    assert_eq!(
        fs::read(&bak).unwrap(),
        b"user edit one\n",
        "backup holds the edit"
    );

    fs::write(&learn, b"user edit two\n").unwrap();
    ok(&s.install(&["--force"]));
    assert_eq!(fs::read(&learn).unwrap(), shipped);
    assert_eq!(
        fs::read(&bak).unwrap(),
        b"user edit one\n",
        "the backup is made once and never overwritten"
    );
}

#[test]
fn foreign_unrecorded_file_is_refused_without_a_manifest() {
    let s = Scratch::new();
    let learn = s.home().join("skills/learn/SKILL.md");
    fs::create_dir_all(learn.parent().unwrap()).unwrap();
    fs::write(&learn, b"foreign learn\n").unwrap();
    let o = s.install(&[]);
    assert!(!o.status.success());
    assert_eq!(fs::read(&learn).unwrap(), b"foreign learn\n");
    // The other nine files still landed; the refused one is not claimed.
    let files = manifest(&s.home())["files"].clone();
    assert_eq!(files.as_object().unwrap().len(), 9);
    assert!(files.get("skills/learn/SKILL.md").is_none());
}

#[test]
fn identical_unrecorded_copy_is_left_unowned_and_uninstall_keeps_it() {
    let s = Scratch::new();
    let (rel, bytes) = payload()
        .into_iter()
        .find(|(r, _)| r.contains("learn"))
        .unwrap();
    let dest = s.home().join(&rel);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, &bytes).unwrap();

    ok(&s.install(&[]));
    assert!(
        manifest(&s.home())["files"].get(&rel).is_none(),
        "left unowned"
    );
    assert_eq!(manifest(&s.home())["files"].as_object().unwrap().len(), 9);

    ok(&s
        .cmd()
        .args(["install", "codex", "--uninstall", "--stage", "1"])
        .output()
        .unwrap());
    assert_eq!(
        fs::read(&dest).unwrap(),
        bytes,
        "the pre-existing copy survives"
    );
    assert!(!s.home().join("skills/attach/SKILL.md").exists());
    assert!(!s.home().join("agents/braind-agent.toml").exists());
}

#[test]
fn uninstall_removes_only_digest_matching_files() {
    let s = Scratch::new();
    ok(&s.install(&[]));
    let foreign = s.home().join("skills/foreign-skill/SKILL.md");
    fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    fs::write(&foreign, b"mine\n").unwrap();
    let learn = s.home().join("skills/learn/SKILL.md");
    fs::write(&learn, b"keep me\n").unwrap();

    let o = s
        .cmd()
        .args(["install", "codex", "--uninstall"])
        .output()
        .unwrap();
    ok(&o);
    assert!(
        text(&o).contains("skills/learn/SKILL.md"),
        "reports the edited file"
    );
    assert_eq!(fs::read(&learn).unwrap(), b"keep me\n", "edited file kept");
    assert_eq!(fs::read(&foreign).unwrap(), b"mine\n", "foreign skill kept");
    assert!(
        !s.home().join("skills/attach").exists(),
        "emptied skill dir removed"
    );
    assert!(!s.home().join("agents/braind-agent.toml").exists());
    assert!(!s.home().join(MANIFEST).exists(), "no owned entries remain");
}

#[test]
fn legacy_manifest_shape_is_adopted_and_upgraded() {
    let s = Scratch::new();
    let payload = payload();
    // A prior release's install: old bytes, recorded in the live schema.
    let mut files = serde_json::Map::new();
    for (rel, _) in &payload {
        let dest = s.home().join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, format!("old {rel}\n")).unwrap();
        files.insert(
            rel.clone(),
            Value::String(sha(format!("old {rel}\n").as_bytes())),
        );
    }
    fs::write(
        s.home().join(MANIFEST),
        serde_json::to_string_pretty(&serde_json::json!({ "files": files })).unwrap() + "\n",
    )
    .unwrap();

    ok(&s.install(&[]));
    for (rel, bytes) in &payload {
        assert_eq!(
            &fs::read(s.home().join(rel)).unwrap(),
            bytes,
            "{rel} upgraded"
        );
        assert_eq!(
            manifest(&s.home())["files"][rel].as_str().unwrap(),
            sha(bytes)
        );
    }
    assert!(
        !s.home().join("skills/learn/SKILL.md.bak-braind").exists(),
        "no backup needed"
    );
}

#[test]
fn a_set_but_empty_codex_home_is_refused() {
    let s = Scratch::new();
    let o = s
        .cmd()
        .env("CODEX_HOME", "")
        .args(["install", "codex"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("CODEX_HOME"), "{}", text(&o));
    assert!(
        !s.root.join("fake-home").exists(),
        "nothing was created under HOME"
    );
}

#[test]
fn unset_codex_home_defaults_to_home_dot_codex() {
    let s = Scratch::new();
    let o = s
        .cmd()
        .env_remove("CODEX_HOME")
        .args(["install", "codex"])
        .output()
        .unwrap();
    ok(&o);
    assert!(s
        .root
        .join("fake-home/.codex/skills/learn/SKILL.md")
        .exists());
}

#[test]
fn dry_run_writes_nothing_not_even_the_lock() {
    let s = Scratch::new();
    let o = s.install(&["--dry-run"]);
    ok(&o);
    assert!(text(&o).contains("would"), "{}", text(&o));
    assert!(
        !s.home().exists(),
        "a dry run creates no directory, lock or manifest"
    );

    // Populated home with an edit: the plan is printed, every byte stays.
    ok(&s.install(&[]));
    fs::write(s.home().join("skills/learn/SKILL.md"), b"edited\n").unwrap();
    let before = tree_hash(&s.home());
    let o = s.install(&["--dry-run", "--force"]);
    ok(&o);
    assert!(text(&o).contains("skills/learn/SKILL.md"));
    assert_eq!(
        tree_hash(&s.home()),
        before,
        "tree byte-identical after --dry-run"
    );
    let o = s
        .cmd()
        .args(["install", "codex", "--uninstall", "--dry-run"])
        .output()
        .unwrap();
    ok(&o);
    assert_eq!(
        tree_hash(&s.home()),
        before,
        "uninstall --dry-run writes nothing"
    );
}

#[test]
fn uninstall_on_an_absent_home_creates_nothing() {
    let s = Scratch::new();
    let o = s
        .cmd()
        .args(["install", "codex", "--uninstall"])
        .output()
        .unwrap();
    ok(&o);
    assert!(!s.home().exists(), "no directory or lock is created");
}

#[test]
fn hooks_and_stage_two_are_refused_until_they_land() {
    let s = Scratch::new();
    for args in [
        vec!["--hooks"],
        vec!["--uninstall", "--stage", "2"],
        vec!["--stage", "2", "--uninstall"],
    ] {
        let o = s.install(&args);
        assert!(!o.status.success(), "{args:?}");
        assert!(
            text(&o).contains("not yet supported"),
            "{args:?}: {}",
            text(&o)
        );
    }
    assert!(!s.home().exists(), "a refused run wrote nothing");
}

#[test]
fn one_install_lock_serializes_concurrent_operations() {
    let s = Scratch::new();
    fs::create_dir_all(s.home()).unwrap();
    let lock = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(s.home().join(".braind-install.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut child = s
        .cmd()
        .args(["install", "codex"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(
        child.try_wait().unwrap().is_none(),
        "install waits on the held lock"
    );
    assert!(!s.home().join(MANIFEST).exists());
    drop(lock);
    assert!(child.wait().unwrap().success());
    assert!(s.home().join(MANIFEST).exists());
}
