//! `braind install codex` stage 1 (skills + agent; stage 2, hooks.json, is
//! the second half of this file): the digest-manifest
//! install/reinstall/uninstall contract, driven through the real binary
//! against scratch homes. Ported from the retained stage-1 cases of
//! clients/codex/hooks/tests/test_install_hooks.sh; no test touches the
//! real ~/.codex (HOME is a scratch dir too, and asserted to be).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use sha2::{Digest, Sha256};

const SKILLS: [&str; 11] = [
    "attach",
    "create-brain",
    "create-skill",
    "decide",
    "detach",
    "discover",
    "forget",
    "learn",
    "prove-rs",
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
        let mut c = self.cmd();
        c.arg("install").arg("codex");
        if !args.contains(&"--dry-run") {
            c.arg("--unrecorded");
        }
        c.args(args).output().unwrap()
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
    assert_eq!(payload.len(), 12);
    assert_eq!(files.len(), 12);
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
    // The other eleven files still landed; the refused one is not claimed.
    let files = manifest(&s.home())["files"].clone();
    assert_eq!(files.as_object().unwrap().len(), 11);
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
    assert_eq!(manifest(&s.home())["files"].as_object().unwrap().len(), 11);

    ok(&s
        .cmd()
        .args([
            "install",
            "codex",
            "--unrecorded",
            "--uninstall",
            "--stage",
            "1",
        ])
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
        .args(["install", "codex", "--unrecorded", "--uninstall"])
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
        .args(["install", "codex", "--unrecorded"])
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
        .args(["install", "codex", "--unrecorded", "--uninstall"])
        .output()
        .unwrap();
    ok(&o);
    assert!(!s.home().exists(), "no directory or lock is created");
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
        .args(["install", "codex", "--unrecorded"])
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

// ---------------------------------------------------------------------------
// Stage 2: $CODEX_HOME/hooks.json (contract plan/braind-hooks:01M8ZTH4TFBPZ2S3RCKP1R6CEE
// rev 4). Every test uses a scratch CODEX_HOME; the live ~/.codex is never read.
// ---------------------------------------------------------------------------

const STATE: &str = ".braind-codex-hooks-state.json";
const HOOKS_BAK: &str = "hooks.json.bak-braind-hooks";
const DESC_7E4F223: &str = include_str!("../src/install/descriptions/hooks_7e4f223.txt");
const DESC_LEGACY: &str = include_str!("../src/install/descriptions/legacy_07414d0.txt");

fn quote(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// M for a given executable path, as the contract defines it.
fn m_for(exe: &str) -> String {
    format!("{} hook session-start --harness codex", quote(exe))
}

/// M_stop for a given executable path, as the contract defines it.
fn m_stop_for(exe: &str) -> String {
    format!("{} hook stop --harness codex", quote(exe))
}

/// M_stop for the binary under test (canonical path).
fn m_stop() -> String {
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_braind")).unwrap();
    m_stop_for(exe.to_str().unwrap())
}

/// M for the binary under test (canonical path).
fn m() -> String {
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_braind")).unwrap();
    m_for(exe.to_str().unwrap())
}

impl Scratch {
    fn hooks_json(&self) -> PathBuf {
        self.home().join("hooks.json")
    }
    fn state(&self) -> PathBuf {
        self.home().join(STATE)
    }
    fn put_hooks(&self, text: &str) {
        fs::create_dir_all(self.home()).unwrap();
        fs::write(self.hooks_json(), text).unwrap();
    }
    fn put_state(&self, v: Value) {
        fs::create_dir_all(self.home()).unwrap();
        fs::write(self.state(), serde_json::to_string_pretty(&v).unwrap()).unwrap();
    }
    fn put_hooks_value(&self, v: &Value) {
        self.put_hooks(&serde_json::to_string_pretty(v).unwrap());
    }
    fn hooks_text(&self) -> String {
        fs::read_to_string(self.hooks_json()).unwrap()
    }
    fn hooks_value(&self) -> Value {
        serde_json::from_str(&self.hooks_text()).unwrap()
    }
    fn state_value(&self) -> Value {
        serde_json::from_slice(&fs::read(self.state()).unwrap()).unwrap()
    }
    fn hooks_install(&self, extra: &[&str]) -> Output {
        let mut a = vec!["--hooks"];
        a.extend_from_slice(extra);
        self.install(&a)
    }
    fn uninstall(&self, extra: &[&str]) -> Output {
        let mut a = vec!["--uninstall"];
        a.extend_from_slice(extra);
        self.install(&a)
    }
    /// Sha of hooks.json and the state file (None when absent).
    fn snapshot(&self) -> (Option<String>, Option<String>) {
        let h = |p: PathBuf| fs::read(p).ok().map(|b| sha(&b));
        (h(self.hooks_json()), h(self.state()))
    }
}

/// A refusal: non-zero exit, the message says why, hooks.json and the state
/// file are byte-identical to `before`.
fn assert_refused(s: &Scratch, o: &Output, before: &(Option<String>, Option<String>), why: &str) {
    assert!(!o.status.success(), "expected a refusal: {}", text(o));
    assert!(text(o).contains(why), "{why:?} not in {}", text(o));
    assert_eq!(&s.snapshot(), before, "a refusal must write nothing");
}

fn owned_group() -> String {
    format!(r#"{{"hooks":[{{"type":"command","command":{:?}}}]}}"#, m())
}

fn session_start_commands(v: &Value) -> Vec<String> {
    v["hooks"]["SessionStart"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["hooks"].as_array().unwrap().iter())
        .map(|h| h["command"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn stage2_session_start_command_is_exactly_m_and_never_the_shell_script() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let raw = s.hooks_text();
    assert!(!raw.contains("braind-session-start.sh"), "{raw}");
    let v = s.hooks_value();
    let want = m();
    assert!(want.ends_with(" hook session-start --harness codex"));
    assert_eq!(session_start_commands(&v), std::slice::from_ref(&want));
    assert_eq!(
        v["hooks"]["SessionStart"][0],
        serde_json::json!({"hooks":[{"type":"command","command":want}]}),
        "exactly the scaffolding group"
    );
    assert_eq!(
        s.state_value(),
        serde_json::json!({"version":3,"created_hooks_json":true,"installed_sha256":sha(&fs::read(s.hooks_json()).unwrap()),"commands":[want]})
    );
}

#[test]
fn stage2_install_also_lands_stage_one_and_ends_with_the_trust_step() {
    let s = Scratch::new();
    let o = s.hooks_install(&[]);
    ok(&o);
    assert!(s.home().join("skills/learn/SKILL.md").exists());
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        out.trim_end()
            .rsplit('\n')
            .take(8)
            .any(|l| l.contains("/hooks")),
        "output ends with the /hooks re-trust step: {out}"
    );
}

#[test]
fn stage2_absent_file_is_created_without_description_and_uninstall_deletes_it() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    assert!(s.hooks_value().get("description").is_none());
    assert!(!s.home().join(HOOKS_BAK).exists(), "nothing to back up");
    ok(&s.uninstall(&[]));
    assert!(!s.hooks_json().exists(), "installer-created file removed");
    assert!(!s.state().exists(), "ownership record retired");
    assert!(!s.home().join("skills/learn").exists(), "stage 1 also gone");
}

#[test]
fn stage2_foreign_groups_and_other_events_keep_bytes_and_order() {
    let s = Scratch::new();
    let foreign = r#"{
  "zeta": 1,
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "timeout": 9,
            "command": "/tools/stop.sh",
            "type": "command"
          }
        ]
      }
    ],
    "SessionStart": [
      {
        "hooks": [
          {
            "timeout": 5,
            "command": "/tools/foreign.sh",
            "type": "command"
          }
        ]
      }
    ]
  },
  "alpha": [
    3,
    1,
    2
  ]
}
"#;
    s.put_hooks(foreign);
    ok(&s.hooks_install(&[]));
    let tail = "          }\n        ]\n      }\n    ]\n  },\n  \"alpha\"";
    let new_tail = format!(
        "          }}\n        ]\n      }},\n      {{\n        \"hooks\": [\n          {{\n            \"type\": \"command\",\n            \"command\": {:?}\n          }}\n        ]\n      }}\n    ]\n  }},\n  \"alpha\"",
        m()
    );
    assert_eq!(foreign.matches(tail).count(), 1);
    let want = foreign.replacen(tail, &new_tail, 1);
    assert_eq!(
        s.hooks_text(),
        want,
        "foreign bytes and key order preserved; M group LAST"
    );
    ok(&s.uninstall(&["--stage", "2"]));
    assert_eq!(
        s.hooks_text(),
        foreign,
        "uninstall restores the foreign document exactly"
    );
    assert!(s.home().join(HOOKS_BAK).exists());
}

#[test]
fn stage2_backup_is_taken_once_and_reinstall_is_a_noop() {
    let s = Scratch::new();
    let orig = "{\n  \"hooks\": {}\n}\n";
    s.put_hooks(orig);
    ok(&s.hooks_install(&[]));
    let bak = s.home().join(HOOKS_BAK);
    assert_eq!(fs::read_to_string(&bak).unwrap(), orig);
    let after = s.snapshot();
    let mtime = fs::metadata(s.hooks_json()).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    ok(&s.hooks_install(&[]));
    assert_eq!(s.snapshot(), after, "reinstall changes no bytes");
    assert_eq!(
        fs::metadata(s.hooks_json()).unwrap().modified().unwrap(),
        mtime,
        "and rewrites nothing"
    );
    ok(&s.uninstall(&["--stage", "2"]));
    assert_eq!(
        fs::read_to_string(&bak).unwrap(),
        orig,
        "backup survives uninstall"
    );
    ok(&s.hooks_install(&[]));
    assert_eq!(
        fs::read_to_string(&bak).unwrap(),
        orig,
        "and a later reinstall"
    );
}

#[test]
fn stage2_owned_group_followed_by_a_user_group_leaves_an_empty_slot() {
    let s = Scratch::new();
    s.put_hooks(&format!(
        r#"{{"hooks":{{"SessionStart":[{},{{"hooks":[{{"type":"command","command":"/tools/user.sh"}}]}}]}}}}"#,
        owned_group()
    ));
    ok(&s.uninstall(&["--stage", "2"]));
    assert_eq!(
        s.hooks_value()["hooks"]["SessionStart"],
        serde_json::json!([{"hooks":[]},{"hooks":[{"type":"command","command":"/tools/user.sh"}]}])
    );
}

#[test]
fn stage2_edited_description_keeps_the_file_after_uninstall() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let mut v = s.hooks_value();
    v["description"] = "my notes".into();
    s.put_hooks_value(&v);
    ok(&s.hooks_install(&[]));
    ok(&s.uninstall(&["--stage", "2"]));
    let v = s.hooks_value();
    assert_eq!(v["description"], "my notes");
    assert!(session_start_commands(&v).is_empty(), "managed entry gone");
}

#[test]
fn stage2_user_added_stop_group_keeps_the_file() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let mut v = s.hooks_value();
    v["hooks"]["Stop"] = serde_json::json!([{"matcher":"user-stop","hooks":[]}]);
    s.put_hooks_value(&v);
    ok(&s.uninstall(&["--stage", "2"]));
    let v = s.hooks_value();
    assert_eq!(
        v["hooks"]["Stop"],
        serde_json::json!([{"matcher":"user-stop","hooks":[]}])
    );
    assert!(session_start_commands(&v).is_empty());
}

#[test]
fn stage2_user_matcher_on_the_sole_group_refuses_reinstall_and_uninstall_changes_nothing() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let mut v = s.hooks_value();
    v["hooks"]["SessionStart"][0]["matcher"] = "startup".into();
    s.put_hooks_value(&v);
    let before = s.snapshot();
    let o = s.hooks_install(&[]);
    assert_refused(&s, &o, &before, "matcher");
    let o = s.uninstall(&["--stage", "2"]);
    ok(&o);
    assert!(
        text(&o).contains("startup"),
        "lists the matcher registration: {}",
        text(&o)
    );
    assert_eq!(s.snapshot(), before, "uninstall changes nothing");
}

#[test]
fn stage2_resume_twin_only_the_owned_group_is_removed_or_refreshed() {
    let s = Scratch::new();
    ok(&s.hooks_install(&["--exe", "/opt/old/braind"]));
    let old = m_for("/opt/old/braind");
    let mut v = s.hooks_value();
    let twin = serde_json::json!({"matcher":"resume","hooks":[{"type":"command","command":old}]});
    v["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .insert(0, twin.clone());
    s.put_hooks_value(&v);

    // New exe: the recorded old command identifies the owned group.
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    assert_eq!(v["hooks"]["SessionStart"][0], twin, "twin untouched");
    assert_eq!(
        v["hooks"]["SessionStart"][1]["hooks"][0]["command"],
        m().as_str()
    );

    ok(&s.uninstall(&["--stage", "2"]));
    let v = s.hooks_value();
    assert_eq!(v["hooks"]["SessionStart"], serde_json::json!([twin]));
}

#[test]
fn stage2_user_deleted_the_owned_group_uninstall_preserves_resume() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let mut v = s.hooks_value();
    v["hooks"]["SessionStart"] =
        serde_json::json!([{"matcher":"resume","hooks":[{"type":"command","command":m()}]}]);
    s.put_hooks_value(&v);
    let before = s.snapshot();
    let o = s.uninstall(&["--stage", "2"]);
    ok(&o);
    assert!(text(&o).contains("resume"), "{}", text(&o));
    assert_eq!(s.snapshot(), before);
}

#[test]
fn stage2_managed_plus_foreign_twin_beside_the_owned_group_refuses_both_ways() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    let mut v = s.hooks_value();
    v["hooks"]["SessionStart"].as_array_mut().unwrap().insert(
        0,
        serde_json::json!({"hooks":[
            {"type":"command","command":m()},
            {"type":"command","command":"/tools/foreign-twin.sh"}]}),
    );
    s.put_hooks_value(&v);
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "hand-merge");
    assert_refused(&s, &s.uninstall(&["--stage", "2"]), &before, "hand-merge");
}

#[test]
fn stage2_duplicates_inside_one_group_around_a_foreign_hook_refuse() {
    let s = Scratch::new();
    s.put_hooks(&format!(
        r#"{{"hooks":{{"SessionStart":[{{"hooks":[{{"type":"command","command":{m:?}}},{{"type":"command","command":"/tools/x.sh"}},{{"type":"command","command":{m:?}}}]}}]}}}}"#,
        m = m()
    ));
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "hand-merge");
    assert_refused(&s, &s.uninstall(&["--stage", "2"]), &before, "hand-merge");
}

#[test]
fn stage2_no_record_the_users_own_resume_registration_survives_a_full_uninstall() {
    let s = Scratch::new();
    let doc = format!(
        r#"{{"hooks":{{"SessionStart":[{{"matcher":"resume","hooks":[{{"type":"command","command":{:?}}}]}}]}}}}"#,
        m()
    );
    s.put_hooks(&doc);
    let before = s.snapshot();
    let o = s.uninstall(&[]);
    ok(&o);
    assert_eq!(
        s.snapshot(),
        before,
        "hooks.json untouched by a full uninstall"
    );
    // With no prior stage-2 record, install appends its own group beside it.
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    assert_eq!(v["hooks"]["SessionStart"][0]["matcher"], "resume");
    assert_eq!(v["hooks"]["SessionStart"].as_array().unwrap().len(), 2);
}

fn legacy_cmd() -> &'static str {
    "/home/user/code/braind/clients/codex/hooks/scripts/braind-session-start.sh"
}

/// The live ~/.codex v2 state shape (read 2026-12-04).
fn v2_active(created: bool) -> Value {
    serde_json::json!({
        "version": 2, "created_hooks_json": created,
        "installed_sha256": "ab", "intended_exists": true,
        "installed": [{"script":"braind-session-start.sh","stage":"2",
                       "event":"SessionStart","command":legacy_cmd()}],
        "settled": true, "prior_state": null,
        "prior_target_exists": true, "prior_target_sha256": "ab"
    })
}

fn legacy_hooks(desc: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "description": desc,
        "hooks": {"SessionStart": [{"hooks":[{"type":"command","command":legacy_cmd()}]}]}
    }))
    .unwrap()
}

#[test]
fn stage2_legacy_v2_active_is_rewritten_in_place_then_deleted_as_scaffolding() {
    let s = Scratch::new();
    s.put_hooks(&legacy_hooks(DESC_7E4F223));
    let mut v2 = v2_active(true);
    v2["installed_sha256"] = sha(&fs::read(s.hooks_json()).unwrap()).into();
    s.put_state(v2);
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    assert_eq!(v["description"], DESC_7E4F223, "description kept");
    assert_eq!(session_start_commands(&v), [m()], "rewritten in place");
    assert_eq!(
        s.state_value(),
        serde_json::json!({"version":3,"created_hooks_json":true,"installed_sha256":sha(&fs::read(s.hooks_json()).unwrap()),"commands":[m()]})
    );
    ok(&s.uninstall(&["--stage", "2"]));
    assert!(!s.hooks_json().exists(), "provable scaffolding is deleted");

    // The 07414d0 description is scaffolding too, when the v2 record vouches
    // for the file's bytes; a record whose sha no longer matches keeps the file.
    s.put_hooks(&legacy_hooks(DESC_LEGACY));
    let mut v2 = v2_active(true);
    s.put_state(v2.clone());
    ok(&s.uninstall(&["--stage", "2"]));
    assert!(s.hooks_json().exists(), "no continuity: the file is kept");
    s.put_hooks(&legacy_hooks(DESC_LEGACY));
    v2["installed_sha256"] = sha(&fs::read(s.hooks_json()).unwrap()).into();
    s.put_state(v2);
    ok(&s.uninstall(&["--stage", "2"]));
    assert!(!s.hooks_json().exists());
}

#[test]
fn stage2_uninstall_retires_the_record_when_the_user_deleted_hooks_json() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    assert!(s.state().exists());
    fs::remove_file(s.hooks_json()).unwrap();
    ok(&s.uninstall(&[]));
    assert!(!s.hooks_json().exists(), "uninstall must not recreate it");
    assert!(!s.state().exists(), "the stale ownership record is retired");
}

#[test]
fn stage2_a_retired_record_no_longer_manages_an_old_command_on_reinstall() {
    let s = Scratch::new();
    // A prior install (legacy shape) owned `legacy_cmd()`; the user then deleted hooks.json.
    s.put_state(v2_active(false));
    ok(&s.uninstall(&["--stage", "2"]));
    assert!(!s.state().exists());
    // A later user-authored file registers that same command in their own group.
    s.put_hooks(&legacy_hooks(DESC_7E4F223));
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    assert_eq!(
        session_start_commands(&v),
        [legacy_cmd().to_string(), m()],
        "the old command is foreign again: kept, with M appended beside it"
    );
    assert_eq!(
        s.state_value(),
        serde_json::json!({"version":3,"created_hooks_json":false,"installed_sha256":null,"commands":[m()]})
    );
}

#[test]
fn stage2_uninstall_with_no_hooks_json_and_no_record_is_a_noop() {
    let s = Scratch::new();
    fs::create_dir_all(s.home()).unwrap();
    let o = s.uninstall(&["--stage", "2"]);
    ok(&o);
    assert!(!s.hooks_json().exists() && !s.state().exists());
}

#[test]
fn stage2_uninstall_dry_run_with_no_hooks_json_keeps_the_record() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    fs::remove_file(s.hooks_json()).unwrap();
    let before = s.snapshot();
    ok(&s.uninstall(&["--stage", "2", "--dry-run"]));
    assert_eq!(s.snapshot(), before, "dry run writes nothing");
}

#[test]
fn stage2_legacy_v2_active_with_edited_description_keeps_the_file() {
    let s = Scratch::new();
    s.put_hooks(&legacy_hooks("edited by the user"));
    s.put_state(v2_active(true));
    ok(&s.uninstall(&["--stage", "2"]));
    let v = s.hooks_value();
    assert_eq!(v["description"], "edited by the user");
    assert!(session_start_commands(&v).is_empty());
}

#[test]
fn stage2_legacy_v2_without_settled_refuses_whole() {
    let s = Scratch::new();
    s.put_hooks(&legacy_hooks(DESC_7E4F223));
    s.put_state(serde_json::json!({"version":2,"installed":[]}));
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "state");
    assert_refused(&s, &s.uninstall(&["--stage", "2"]), &before, "state");
    // Whole-record validation: a malformed ACTIVE record refuses too.
    s.put_state(
        serde_json::json!({"version":2,"created_hooks_json":true,"installed":[{"command":7}]}),
    );
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "state");
}

#[test]
fn stage2_the_unsettled_legacy_record_recovery_leaves_one_registration() {
    let s = Scratch::new();
    s.put_hooks(&legacy_hooks(DESC_7E4F223));
    s.put_state(serde_json::json!({
        "version": 2, "created_hooks_json": true,
        "installed": [{ "command": legacy_cmd() }]
    }));
    let refused = text(&s.hooks_install(&[]));
    assert!(
        refused.contains(&format!("entries that run `{}`", legacy_cmd())),
        "{refused}"
    );

    // Exactly what the message asks for.
    let mut doc = s.hooks_value();
    for groups in doc["hooks"].as_object_mut().unwrap().values_mut() {
        groups.as_array_mut().unwrap().retain(|g| {
            g["hooks"]
                .as_array()
                .is_none_or(|h| h.iter().all(|e| e["command"] != legacy_cmd()))
        });
    }
    s.put_hooks_value(&doc);
    fs::rename(s.state(), s.state().with_extension("aside")).unwrap();

    ok(&s.hooks_install(&[]));
    assert_eq!(session_start_commands(&s.hooks_value()), [m()]);
}

#[test]
fn stage2_symlinked_or_invalid_hooks_json_is_refused() {
    let s = Scratch::new();
    fs::create_dir_all(s.home()).unwrap();
    fs::write(s.root.join("real.json"), "{}").unwrap();
    std::os::unix::fs::symlink(s.root.join("real.json"), s.hooks_json()).unwrap();
    let o = s.hooks_install(&[]);
    assert!(
        !o.status.success() && text(&o).contains("symlink"),
        "{}",
        text(&o)
    );
    assert_eq!(fs::read_to_string(s.root.join("real.json")).unwrap(), "{}");
    assert!(
        !s.home().join("skills").exists(),
        "refused before stage 1 wrote anything"
    );
    fs::remove_file(s.hooks_json()).unwrap();

    s.put_hooks("{ not json");
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "not valid JSON");
    assert_refused(
        &s,
        &s.uninstall(&["--stage", "2"]),
        &before,
        "not valid JSON",
    );
    assert!(!s.home().join("skills").exists());
}

#[test]
fn stage2_inline_hooks_table_in_config_toml_warns() {
    let s = Scratch::new();
    fs::create_dir_all(s.home()).unwrap();
    fs::write(
        s.home().join("config.toml"),
        "[[hooks.SessionStart]]\nmatcher = \"startup\"\n",
    )
    .unwrap();
    let o = s.hooks_install(&[]);
    ok(&o);
    assert!(
        text(&o).contains("WARNING") && text(&o).contains("[hooks]"),
        "{}",
        text(&o)
    );
    // Trust state alone is not a definition.
    fs::write(s.home().join("config.toml"), "[hooks.state]\nx = 1\n").unwrap();
    let o = s.hooks_install(&[]);
    ok(&o);
    assert!(!text(&o).contains("WARNING"), "{}", text(&o));
}

#[test]
fn stage2_a_command_one_byte_different_from_m_is_never_touched() {
    let s = Scratch::new();
    let near = format!("{} ", m()); // one trailing byte
    let doc = format!(
        r#"{{"hooks":{{"SessionStart":[{{"hooks":[{{"type":"command","command":{near:?}}}]}}]}}}}"#
    );
    s.put_hooks(&doc);
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    assert_eq!(
        session_start_commands(&v),
        [near.clone(), m()],
        "near-miss kept, M appended"
    );
    ok(&s.uninstall(&["--stage", "2"]));
    assert_eq!(session_start_commands(&s.hooks_value()), [near]);
}

fn retired_state(created: bool, settled: Option<bool>) -> Value {
    let mut v = serde_json::json!({
        "version": 2, "created_hooks_json": created, "installed_sha256": "ab",
        "intended_exists": true, "installed": [],
        "protected": [{"script":"braind-session-start.sh","event":"SessionStart"}],
        "prior_state": null, "prior_target_exists": true, "prior_target_sha256": "ab",
        "legacy_v1": false, "backup_owed": false
    });
    if let Some(b) = settled {
        v["settled"] = b.into();
    }
    v
}

#[test]
fn stage2_shell_uninstall_then_rust_install_adopts_the_settled_retirement() {
    let s = Scratch::new();
    let doc = format!(
        r#"{{"hooks":{{"SessionStart":[{{"hooks":[{{"type":"command","command":"/tools/foreign.sh"}}]}},{{"matcher":"resume","hooks":[{{"type":"command","command":{:?}}}]}}]}}}}"#,
        legacy_cmd()
    );
    s.put_hooks(&doc);
    s.put_state(retired_state(false, Some(true)));
    ok(&s.hooks_install(&[]));
    let v = s.hooks_value();
    let groups = v["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0]["hooks"][0]["command"], "/tools/foreign.sh");
    assert_eq!(groups[1]["matcher"], "resume");
    assert_eq!(groups[1]["hooks"][0]["command"], legacy_cmd());
    assert_eq!(
        groups[2],
        serde_json::json!({"hooks":[{"type":"command","command":m()}]}),
        "M group LAST"
    );
    assert_eq!(
        s.state_value(),
        serde_json::json!({"version":3,"created_hooks_json":false,"installed_sha256":"ab","commands":[m()]})
    );
    ok(&s.uninstall(&["--stage", "2"]));
    let v = s.hooks_value();
    assert_eq!(
        session_start_commands(&v),
        ["/tools/foreign.sh", legacy_cmd()],
        "only M's group removed; the file is kept"
    );
}

#[test]
fn stage2_a_retirement_record_without_settled_refuses_whole() {
    let s = Scratch::new();
    s.put_hooks(r#"{"hooks":{"SessionStart":[]}}"#);
    s.put_state(retired_state(false, None));
    let before = s.snapshot();
    assert_refused(&s, &s.hooks_install(&[]), &before, "state");
    assert_refused(&s, &s.uninstall(&["--stage", "2"]), &before, "state");
}

#[test]
fn uninstall_without_stage_removes_stage_two_then_stage_one_and_stage_flags_select() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    ok(&s.uninstall(&["--stage", "1"]));
    assert!(s.hooks_json().exists(), "--stage 1 leaves hooks");
    assert!(!s.home().join("skills/learn").exists());
    ok(&s.install(&[]));
    ok(&s.uninstall(&["--stage", "2"]));
    assert!(!s.hooks_json().exists());
    assert!(
        s.home().join("skills/learn/SKILL.md").exists(),
        "--stage 2 leaves skills"
    );
    ok(&s.hooks_install(&[]));
    let o = s.uninstall(&[]);
    ok(&o);
    let out = text(&o);
    assert!(
        out.find("stage 2").unwrap() < out.rfind("stage 1").unwrap(),
        "stage 2 is reported before stage 1: {out}"
    );
    assert!(!s.hooks_json().exists() && !s.home().join("skills/learn").exists());
}

#[test]
fn stage2_refusal_on_uninstall_happens_before_stage_one_is_touched() {
    let s = Scratch::new();
    ok(&s.hooks_install(&[]));
    s.put_hooks("{ not json");
    let before = s.snapshot();
    let tree = tree_hash(&s.home().join("skills"));
    assert_refused(&s, &s.uninstall(&[]), &before, "not valid JSON");
    assert_eq!(
        tree_hash(&s.home().join("skills")),
        tree,
        "stage 1 untouched"
    );
}

#[test]
fn stage2_dry_run_writes_nothing() {
    let s = Scratch::new();
    let o = s.hooks_install(&["--dry-run"]);
    ok(&o);
    assert!(text(&o).contains("would"), "{}", text(&o));
    assert!(!s.home().exists());
    ok(&s.hooks_install(&[]));
    let before = tree_hash(&s.home());
    ok(&s.uninstall(&["--dry-run"]));
    assert_eq!(tree_hash(&s.home()), before);
}

#[test]
fn stage2_flag_combinations_are_validated() {
    let s = Scratch::new();
    for args in [vec!["--uninstall", "--hooks"], vec!["--stage", "2"]] {
        let o = s.install(&args);
        assert!(!o.status.success(), "{args:?}");
    }
    assert!(!s.home().exists());
}

#[test]
fn stage2_reinstall_after_user_added_empty_group_keeps_hooks_json_on_uninstall() {
    let s = Scratch::new();
    ok(&s.hooks_install(&["--exe", "/opt/bin-a/braind"]));
    let mut v = s.hooks_value();
    v["hooks"]["SessionStart"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"hooks":[]}));
    s.put_hooks_value(&v);

    // Relocated binary rewrites hooks.json; must not launder continuity.
    ok(&s.hooks_install(&["--exe", "/opt/bin-b/braind"]));
    ok(&s.uninstall(&["--stage", "2", "--exe", "/opt/bin-b/braind"]));
    assert!(
        s.hooks_json().exists(),
        "hooks.json with user-added empty group must be kept"
    );
    assert_eq!(
        s.hooks_value()["hooks"]["SessionStart"],
        serde_json::json!([{"hooks":[]}, {"hooks":[]}])
    );
}

// ---------------------------------------------------------------------------
// Recorded operations (item 64; contract plan/braind-hooks:01M8ZWZWS63X749WW7GEJHMKR8 rev 10).
// Every test runs an in-process HTTP /mcp daemon over a temp BRAIND_HOME,
// asserts config.toml byte-equal after every test, and asserts CODEX_HOME
// tree sha256 unchanged on every refusal.
// ---------------------------------------------------------------------------
mod recorded {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use brain_core::BrainName;
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::{BraindHome, CollectionSchema, FieldKind, FieldSpec};
    use braind::config::Config;
    use braind::state::AppState;
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::util::ServiceExt;

    const TOKEN: &str = "recorded-test-token";

    /// Runs once, after the daemon has applied the next `state put` and
    /// before the installer sees the reply.
    type AfterPut = Arc<std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>>;

    pub(super) struct TestDaemon {
        _dir: tempfile::TempDir,
        braind_home: PathBuf,
        state: Arc<AppState>,
        refuse_puts: Arc<AtomicBool>,
        after_put: AfterPut,
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for TestDaemon {
        fn drop(&mut self) {
            if let Some(tx) = self.shutdown.take() {
                let _ = tx.send(());
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    impl TestDaemon {
        pub(super) fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let braind_home = dir.path().to_path_buf();
            let mut config = Config::default();
            config.origin.user = Some("tester".into());
            config.origin.host = Some("testhost".into());
            let embedder = Arc::new(HashEmbedder::new(64));
            let state = AppState::open(
                BraindHome::new(&braind_home),
                config,
                embedder.clone(),
                embedder,
            )
            .unwrap();
            let refuse_puts = Arc::new(AtomicBool::new(false));
            let inner_router = braind::mcp::router(state.clone(), TOKEN.to_string());
            let flag = refuse_puts.clone();
            let after_put = AfterPut::default();
            let hook = after_put.clone();
            let app = axum::Router::new().route(
                "/mcp",
                axum::routing::post(move |req: Request<Body>| {
                    let inner = inner_router.clone();
                    let flag = flag.clone();
                    let hook = hook.clone();
                    async move {
                        let (parts, body) = req.into_parts();
                        let bytes = body.collect().await.unwrap().to_bytes();
                        if flag.load(Ordering::SeqCst) {
                            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                                let is_put = v.pointer("/params/name").and_then(|x| x.as_str())
                                    == Some("state")
                                    && v.pointer("/params/arguments/op").and_then(|x| x.as_str())
                                        == Some("put");
                                if is_put {
                                    let id = v.get("id").cloned().unwrap_or(json!(1));
                                    let reply = json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "isError": true,
                                            "content": [{ "type": "text", "text": "{\"error\":\"injected daemon put refusal\"}" }]
                                        }
                                    });
                                    return (
                                        StatusCode::OK,
                                        [("content-type", "application/json")],
                                        reply.to_string(),
                                    )
                                        .into_response();
                                }
                            }
                        }
                        let is_put = serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| {
                            v.pointer("/params/arguments/op").and_then(|x| x.as_str())
                                == Some("put")
                        });
                        let rebuilt = Request::from_parts(parts, Body::from(bytes));
                        let reply = inner.oneshot(rebuilt).await.unwrap().into_response();
                        if is_put {
                            if let Some(run) = hook.lock().unwrap().take() {
                                run();
                            }
                        }
                        reply
                    }
                }),
            );

            let (port_tx, port_rx) = std::sync::mpsc::channel::<u16>();
            let (shut_tx, shut_rx) = tokio::sync::oneshot::channel::<()>();
            let thread = std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let port = listener.local_addr().unwrap().port();
                    port_tx.send(port).unwrap();
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            let _ = shut_rx.await;
                        })
                        .await
                        .unwrap();
                });
            });
            let port = port_rx.recv().unwrap();
            fs::write(
                braind_home.join("config.toml"),
                format!("[daemon]\nbind = \"127.0.0.1\"\nport = {port}\n"),
            )
            .unwrap();
            fs::write(braind_home.join("token"), TOKEN).unwrap();
            fs::set_permissions(braind_home.join("token"), fs::Permissions::from_mode(0o600))
                .unwrap();

            TestDaemon {
                _dir: dir,
                braind_home,
                state,
                refuse_puts,
                after_put,
                shutdown: Some(shut_tx),
                thread: Some(thread),
            }
        }

        /// Edit the target between the installer's journal write and its
        /// first file write, as another program could.
        pub(super) fn once_journalled(&self, edit: impl FnOnce() + Send + 'static) {
            *self.after_put.lock().unwrap() = Some(Box::new(edit));
        }

        fn cmd(&self, codex_home: &Path, fake_home: &Path) -> Command {
            let mut c = Command::new(env!("CARGO_BIN_EXE_braind"));
            c.env("HOME", fake_home)
                .env("CODEX_HOME", codex_home)
                .env("BRAIND_HOME", &self.braind_home)
                .env_remove("BRAIND_INSTALL_FAULT")
                .env_remove("BRAIND_INSTALL_PASSWD_HOME");
            c
        }

        pub(super) fn ops_init(&self, fake_home: &Path, extra: &[&str]) -> Output {
            let mut c = Command::new(env!("CARGO_BIN_EXE_braind"));
            c.env("HOME", fake_home)
                .env("BRAIND_HOME", &self.braind_home)
                .args(["install", "ops-init"])
                .args(extra);
            c.output().unwrap()
        }

        pub(super) fn codex(&self, codex_home: &Path, fake_home: &Path, args: &[&str]) -> Output {
            self.cmd(codex_home, fake_home)
                .args(["install", "codex"])
                .args(args)
                .output()
                .unwrap()
        }

        pub(super) fn codex_fault(
            &self,
            codex_home: &Path,
            fake_home: &Path,
            args: &[&str],
            k: usize,
        ) -> Output {
            self.cmd(codex_home, fake_home)
                .env("BRAIND_INSTALL_FAULT", format!("after:{k}"))
                .args(["install", "codex"])
                .args(args)
                .output()
                .unwrap()
        }

        pub(super) fn rows(&self, brain: &str) -> Vec<(String, Value)> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let name = BrainName::parse(brain).unwrap();
            let Ok(b) = rt.block_on(self.state.brain(&name)) else {
                return Vec::new();
            };
            let Ok(mut docs) = b.partition.collections().list("hook_ops", &[], 500) else {
                return Vec::new();
            };
            docs.sort_by(|a, b| b.key.cmp(&a.key));
            docs.into_iter().map(|d| (d.key, d.body)).collect()
        }

        fn put_synthetic_row(&self, brain: &str, key: &str, body: Value) {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let name = BrainName::parse(brain).unwrap();
            let b = rt.block_on(self.state.brain(&name)).unwrap();
            b.partition
                .collections()
                .put("hook_ops", key, body)
                .unwrap();
        }
    }

    pub(super) fn owned_tree_hash(dir: &Path) -> Option<String> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.file_name().and_then(|n| n.to_str()) == Some(".braind-install.lock") {
                    continue;
                }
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

    pub(super) fn cfg_bytes(home: &Path) -> Option<Vec<u8>> {
        fs::read(home.join("config.toml")).ok()
    }

    fn seed_state_a(home: &Path) {
        fs::create_dir_all(home).unwrap();
        let hooks = legacy_hooks(DESC_7E4F223);
        fs::write(home.join("hooks.json"), &hooks).unwrap();
        let mut v2 = v2_active(true);
        v2["installed_sha256"] = sha(hooks.as_bytes()).into();
        fs::write(
            home.join(STATE),
            serde_json::to_string_pretty(&v2).unwrap() + "\n",
        )
        .unwrap();
        fs::write(
            home.join("config.toml"),
            "[projects.\"/home/tester/repo\"]\ntrust_level = \"trusted\"\n",
        )
        .unwrap();
    }

    pub(super) fn seed_state_b(home: &Path) {
        fs::create_dir_all(home).unwrap();
        fs::write(home.join("config.toml"), "model = \"gpt-5\"\n").unwrap();
    }

    // 1. WRITE-AHEAD: daemon unreachable or put refused -> refuses, nothing written;
    //    collection absent -> refuses naming ops-init; ops-init twice ok; different schema refuses.
    #[test]
    fn test_01_write_ahead_and_ops_init() {
        let s = Scratch::new();
        let home = s.home();
        let fake_home = s.root.join("fake-home");
        seed_state_b(&home);
        let orig_cfg = cfg_bytes(&home);
        let before = tree_hash(&home);

        // Daemon unreachable (no daemon at bogus BRAIND_HOME).
        let dead_braind = s.root.join("dead-braind");
        fs::create_dir_all(&dead_braind).unwrap();
        fs::write(
            dead_braind.join("config.toml"),
            "[daemon]\nbind = \"127.0.0.1\"\nport = 1\n",
        )
        .unwrap();
        fs::write(dead_braind.join("token"), "tok").unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("HOME", &fake_home)
            .env("CODEX_HOME", &home)
            .env("BRAIND_HOME", &dead_braind)
            .args(["install", "codex", "--hooks"])
            .output()
            .unwrap();
        assert!(!o.status.success(), "unreachable daemon must refuse");
        assert_eq!(tree_hash(&home), before, "nothing written when daemon down");
        assert_eq!(cfg_bytes(&home), orig_cfg);

        let d = TestDaemon::start();

        // Collection absent -> refuses naming ops-init.
        let o = d.codex(&home, &fake_home, &["--hooks"]);
        assert!(!o.status.success());
        assert!(text(&o).contains("ops-init"), "{}", text(&o));
        assert_eq!(
            tree_hash(&home),
            before,
            "nothing written when collection absent"
        );

        // ops-init twice ok.
        ok(&d.ops_init(&fake_home, &[]));
        ok(&d.ops_init(&fake_home, &[]));

        // Daemon refuses put -> refuses before any write.
        d.refuse_puts.store(true, Ordering::SeqCst);
        let o = d.codex(&home, &fake_home, &["--hooks"]);
        assert!(!o.status.success());
        assert_eq!(tree_hash(&home), before, "put refusal writes nothing");
        assert!(d.rows("hook-ops").is_empty());
        d.refuse_puts.store(false, Ordering::SeqCst);

        // Different declared schema refuses ops-init.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let bad = BrainName::parse("bad-ops").unwrap();
        rt.block_on(d.state.create_brain(&bad, "bad")).unwrap();
        let bad_brain = rt.block_on(d.state.brain(&bad)).unwrap();
        bad_brain
            .partition
            .collections()
            .declare(
                "hook_ops",
                &CollectionSchema {
                    fields: vec![FieldSpec {
                        name: "other".into(),
                        kind: FieldKind::String,
                        required: true,
                        indexed: false,
                        project: false,
                    }],
                },
                "wrong",
            )
            .unwrap();
        let o = d.ops_init(&fake_home, &["--ops-brain", "bad-ops"]);
        assert!(!o.status.success(), "different schema must refuse");
        assert_eq!(cfg_bytes(&home), orig_cfg);
    }

    // 2. CONVERGENCE (property, core test): stage-1 install, --hooks on state A,
    //    --hooks on state B, --uninstall --stage 2, and --revert of each; for every k,
    //    fault after write k; other recorded op refuses naming argv; second fault during
    //    rerun converges; F4 PIN verified.
    #[test]
    fn test_02_convergence_property_and_f4_pin() {
        let d = TestDaemon::start();
        let root_scratch = Scratch::new();
        ok(&d.ops_init(&root_scratch.root.join("fh"), &[]));

        // Helper: run one convergence check for a setup closure + op argv + number of writes N.
        let check_scenario = |label: &str,
                              setup: &dyn Fn(&Path, &Path),
                              argv: &[&str],
                              other_argv: &[&str],
                              n_writes: usize| {
            // Uninterrupted reference run.
            let ref_dir = Scratch::new();
            let ref_home = ref_dir.home();
            let ref_fh = ref_dir.root.join("fh");
            setup(&ref_home, &ref_fh);
            let orig_cfg = cfg_bytes(&ref_home);
            ok(&d.codex(&ref_home, &ref_fh, argv));
            let want_tree = owned_tree_hash(&ref_home);
            assert_eq!(cfg_bytes(&ref_home), orig_cfg, "{label} ref config.toml");

            for k in 1..=n_writes {
                let s = Scratch::new();
                let h = s.home();
                let fh = s.root.join("fh");
                setup(&h, &fh);
                let init_cfg = cfg_bytes(&h);
                let canon_target = fs::canonicalize(&h)
                    .unwrap_or_else(|_| h.clone())
                    .to_string_lossy()
                    .into_owned();
                let before_count = d
                    .rows("hook-ops")
                    .into_iter()
                    .filter(|(_, b)| b["target"] == canon_target)
                    .count();

                // Fault after write k.
                let o = d.codex_fault(&h, &fh, argv, k);
                assert!(
                    !o.status.success(),
                    "{label} k={k} should fault: {}",
                    text(&o)
                );
                let target_rows: Vec<_> = d
                    .rows("hook-ops")
                    .into_iter()
                    .filter(|(_, b)| b["target"] == canon_target)
                    .collect();
                assert_eq!(target_rows.len(), before_count + 1, "{label} k={k} one row");
                let (op_id, body) = &target_rows[0];
                assert_eq!(body["status"], "begun", "{label} k={k} row begun");

                // Another recorded op refuses naming the argv, tree unchanged.
                let mid_tree = tree_hash(&h);
                let block = d.codex(&h, &fh, other_argv);
                assert!(
                    !block.status.success(),
                    "{label} k={k} other op must refuse"
                );
                let btxt = text(&block);
                assert!(
                    btxt.contains(op_id) && btxt.contains("braind install codex"),
                    "{label} k={k} refusal must name op+argv: {btxt}"
                );
                assert_eq!(
                    tree_hash(&h),
                    mid_tree,
                    "{label} k={k} refusal writes nothing"
                );

                // A second fault during the rerun also converges (when writes remain).
                if k < n_writes {
                    let o2 = d.codex_fault(&h, &fh, argv, 1);
                    assert!(!o2.status.success(), "{label} k={k} 2nd fault");
                    let rows2: Vec<_> = d
                        .rows("hook-ops")
                        .into_iter()
                        .filter(|(_, b)| b["target"] == canon_target)
                        .collect();
                    assert_eq!(
                        rows2.len(),
                        before_count + 1,
                        "{label} k={k} same row on 2nd fault"
                    );
                    assert_eq!(rows2[0].0, *op_id);
                    assert_eq!(rows2[0].1["status"], "begun");
                }

                // Re-running the argv finishes the SAME row `done` and matches uninterrupted tree.
                ok(&d.codex(&h, &fh, argv));
                let final_rows: Vec<_> = d
                    .rows("hook-ops")
                    .into_iter()
                    .filter(|(_, b)| b["target"] == canon_target)
                    .collect();
                assert_eq!(
                    final_rows.len(),
                    before_count + 1,
                    "{label} k={k} same row finished"
                );
                assert_eq!(final_rows[0].0, *op_id);
                assert_eq!(final_rows[0].1["status"], "done");
                assert_eq!(
                    owned_tree_hash(&h),
                    want_tree,
                    "{label} k={k} converged tree != uninterrupted"
                );
                assert_eq!(
                    cfg_bytes(&h),
                    init_cfg,
                    "{label} k={k} config.toml unchanged"
                );
            }
        };

        // (a) Stage-1 fresh install (11 files + manifest = 12 writes).
        check_scenario(
            "stage1-install",
            &|h, _| seed_state_b(h),
            &[],
            &["--uninstall", "--stage", "1"],
            12,
        );

        // (b) --hooks on State A (stage 1 already installed so stage 2 has 2 writes: hooks.json + state;
        //     also covers v2 upgrade + config.toml with project table).
        check_scenario(
            "stage2-state-a",
            &|h, fh| {
                seed_state_a(h);
                ok(&d.codex(h, fh, &[]));
            },
            &["--hooks"],
            &["--uninstall", "--stage", "2"],
            2,
        );

        // (c) --hooks on State B (stage 1 already installed -> 2 writes: hooks.json + state).
        check_scenario(
            "stage2-state-b",
            &|h, fh| {
                seed_state_b(h);
                ok(&d.codex(h, fh, &[]));
            },
            &["--hooks"],
            &["--uninstall", "--stage", "2"],
            2,
        );

        // (d) --uninstall --stage 2 (2 writes: hooks.json + state).
        check_scenario(
            "uninstall-stage2",
            &|h, fh| {
                seed_state_b(h);
                ok(&d.codex(h, fh, &["--hooks"]));
            },
            &["--uninstall", "--stage", "2"],
            &["--hooks"],
            2,
        );

        // (e) --revert of each of (a), (b), (c), (d): fault after every k and converge.
        for (label, setup_then_op, op_argv, n_writes) in [
            ("revert-stage1", "b", vec![], 12usize),
            ("revert-state-a", "a_s1", vec!["--hooks"], 2),
            ("revert-state-b", "b_s1", vec!["--hooks"], 2),
            (
                "revert-uninstall-s2",
                "b_hooks",
                vec!["--uninstall", "--stage", "2"],
                2,
            ),
        ] {
            for k in 1..=n_writes {
                let s = Scratch::new();
                let h = s.home();
                let fh = s.root.join("fh");
                match setup_then_op {
                    "b" => seed_state_b(&h),
                    "a_s1" => {
                        seed_state_a(&h);
                        ok(&d.codex(&h, &fh, &[]));
                    }
                    "b_s1" => {
                        seed_state_b(&h);
                        ok(&d.codex(&h, &fh, &[]));
                    }
                    "b_hooks" => {
                        seed_state_b(&h);
                        ok(&d.codex(&h, &fh, &["--hooks"]));
                    }
                    _ => unreachable!(),
                }
                let orig_cfg = cfg_bytes(&h);
                let pre_op_tree = owned_tree_hash(&h);
                ok(&d.codex(&h, &fh, &op_argv));
                let canon_target = fs::canonicalize(&h).unwrap().to_string_lossy().into_owned();
                let op_id = d
                    .rows("hook-ops")
                    .into_iter()
                    .find(|(_, b)| b["target"] == canon_target)
                    .unwrap()
                    .0;
                let rev_args = ["--revert", op_id.as_str()];
                let o = d.codex_fault(&h, &fh, &rev_args, k);
                assert!(!o.status.success(), "{label} k={k} should fault");
                let rev_id = d
                    .rows("hook-ops")
                    .into_iter()
                    .find(|(_, b)| b["target"] == canon_target && b["status"] == "begun")
                    .expect("begun revert row")
                    .0;
                // Another op refuses.
                let mid = tree_hash(&h);
                let blk = d.codex(&h, &fh, &["--hooks"]);
                assert!(!blk.status.success());
                assert!(text(&blk).contains(&rev_id));
                assert_eq!(tree_hash(&h), mid, "{label} k={k} refusal writes nothing");
                // Second fault during revert rerun also converges.
                if k < n_writes {
                    let o2 = d.codex_fault(&h, &fh, &rev_args, 1);
                    assert!(!o2.status.success(), "{label} k={k} 2nd fault");
                }
                // Re-running --revert <op> converges the SAME revert row to done.
                ok(&d.codex(&h, &fh, &rev_args));
                let rows: Vec<_> = d
                    .rows("hook-ops")
                    .into_iter()
                    .filter(|(_, b)| b["target"] == canon_target)
                    .collect();
                assert_eq!(rows[0].0, rev_id);
                assert_eq!(rows[0].1["status"], "done");
                assert_eq!(cfg_bytes(&h), orig_cfg, "{label} k={k} config.toml");
                // Note: state A creates .bak-braind-hooks during install which survives revert,
                // so for b / b_s1 / b_hooks check exact pre-op tree parity!
                if setup_then_op != "a_s1" {
                    assert_eq!(
                        owned_tree_hash(&h),
                        pre_op_tree,
                        "{label} k={k} tree restored"
                    );
                }
            }
        }

        // F4 PIN: State B faulted after k=1 (hooks.json published, state NOT written):
        // rerun writes state with created_hooks_json: true; following --uninstall --stage 2
        // DELETES hooks.json, as after an uninterrupted install.
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);
        ok(&d.codex(&h, &fh, &[])); // land stage 1 first so stage 2 write #1 is hooks.json
        let o = d.codex_fault(&h, &fh, &["--hooks"], 1);
        assert!(!o.status.success());
        assert!(h.join("hooks.json").exists(), "hooks.json published at k=1");
        assert!(!h.join(STATE).exists(), "state file not yet written at k=1");
        ok(&d.codex(&h, &fh, &["--hooks"]));
        let st: Value = serde_json::from_slice(&fs::read(h.join(STATE)).unwrap()).unwrap();
        assert_eq!(
            st["created_hooks_json"], true,
            "F4 PIN: created_hooks_json must stay true"
        );
        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "2"]));
        assert!(
            !h.join("hooks.json").exists(),
            "F4 PIN: following --uninstall --stage 2 must delete hooks.json"
        );
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }

    // 3. REVERT stage-2 install on state A: shell entry back at (g,h), v2 state restored,
    //    foreign group after ours and unrelated config.toml edit survive; rerun inert;
    //    revert of the revert refuses.
    #[test]
    fn test_03_revert_stage2_state_a() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_a(&h);
        let orig_v2 = fs::read(h.join(STATE)).unwrap();

        ok(&d.codex(&h, &fh, &["--hooks"]));
        let op_id = d.rows("hook-ops")[0].0.clone();

        // Append a foreign group after ours AND edit config.toml.
        let mut hv: Value =
            serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        let foreign_group = json!({"hooks": [{"type": "command", "command": "/tools/after.sh"}]});
        hv["hooks"]["SessionStart"]
            .as_array_mut()
            .unwrap()
            .push(foreign_group.clone());
        fs::write(
            h.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();
        fs::write(
            h.join("config.toml"),
            "[projects.\"/home/tester/repo\"]\ntrust_level = \"trusted\"\n[other]\nk = 1\n",
        )
        .unwrap();
        let cfg_after_edit = cfg_bytes(&h);

        // Revert install.
        let out = d.codex(&h, &fh, &["--revert", &op_id]);
        ok(&out);
        assert!(
            text(&out).contains("/hooks"),
            "revert changing slot prints /hooks"
        );
        let hv: Value = serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        let groups = hv["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups[0]["hooks"][0]["command"],
            legacy_cmd(),
            "shell entry back at (0,0)"
        );
        assert_eq!(
            groups[1], foreign_group,
            "foreign group after ours survived"
        );
        assert_eq!(
            fs::read(h.join(STATE)).unwrap(),
            orig_v2,
            "v2 state restored byte-equal"
        );
        assert_eq!(cfg_bytes(&h), cfg_after_edit, "config.toml edit survived");

        // Rerun --revert <op_id> is inert.
        let before_rerun = tree_hash(&h);
        ok(&d.codex(&h, &fh, &["--revert", &op_id]));
        assert_eq!(tree_hash(&h), before_rerun, "rerun inert");

        // Revert of the revert refuses.
        let rev_id = d.rows("hook-ops")[0].0.clone();
        assert_eq!(d.rows("hook-ops")[0].1["op"], "revert");
        let before_refuse = tree_hash(&h);
        let o = d.codex(&h, &fh, &["--revert", &rev_id]);
        assert!(!o.status.success(), "revert of revert must refuse");
        assert_eq!(tree_hash(&h), before_refuse);
        assert_eq!(cfg_bytes(&h), cfg_after_edit);
    }

    // 4. STATE B: hooks.json absent before install; revert removes file and state;
    //    foreign-appended variant leaves `{"hooks":[]}`. Live shape: --uninstall --stage 2
    //    deletes the file; --revert re-creates it byte-equal.
    #[test]
    fn test_04_state_b_and_live_shape_revert() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        // 4a: State B untouched -> revert removes hooks.json and state.
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        seed_state_b(&h1);
        let c1 = cfg_bytes(&h1);
        ok(&d.codex(&h1, &fh1, &["--hooks"]));
        let op1 = d.rows("hook-ops")[0].0.clone();
        ok(&d.codex(&h1, &fh1, &["--revert", &op1]));
        assert!(!h1.join("hooks.json").exists());
        assert!(!h1.join(STATE).exists());
        assert_eq!(cfg_bytes(&h1), c1);

        // 4b: State B with foreign group appended after ours -> revert leaves {"hooks":[]}.
        let s2 = Scratch::new();
        let h2 = s2.home();
        let fh2 = s2.root.join("fh");
        seed_state_b(&h2);
        let c2 = cfg_bytes(&h2);
        ok(&d.codex(&h2, &fh2, &["--hooks"]));
        let op2 = d.rows("hook-ops")[0].0.clone();
        let mut hv: Value =
            serde_json::from_slice(&fs::read(h2.join("hooks.json")).unwrap()).unwrap();
        let foreign = json!({"hooks": [{"type": "command", "command": "/tools/user.sh"}]});
        hv["hooks"]["SessionStart"]
            .as_array_mut()
            .unwrap()
            .push(foreign.clone());
        fs::write(
            h2.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();
        ok(&d.codex(&h2, &fh2, &["--revert", &op2]));
        let hv: Value = serde_json::from_slice(&fs::read(h2.join("hooks.json")).unwrap()).unwrap();
        assert_eq!(hv["hooks"]["SessionStart"], json!([{"hooks": []}, foreign]));
        assert!(!h2.join(STATE).exists());
        assert_eq!(cfg_bytes(&h2), c2);

        // 4c: Live shape (created_hooks_json, one owned group): uninstall deletes, revert re-creates byte-equal.
        let s3 = Scratch::new();
        let h3 = s3.home();
        let fh3 = s3.root.join("fh");
        seed_state_b(&h3);
        let c3 = cfg_bytes(&h3);
        let live_hooks = serde_json::to_string_pretty(&json!({
            "description": DESC_7E4F223,
            "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": m()}]}]}
        }))
        .unwrap()
            + "\n";
        fs::write(h3.join("hooks.json"), &live_hooks).unwrap();
        let live_state = serde_json::to_string_pretty(&json!({
            "version": 3,
            "created_hooks_json": true,
            "installed_sha256": sha(live_hooks.as_bytes()),
            "commands": [m()]
        }))
        .unwrap()
            + "\n";
        fs::write(h3.join(STATE), &live_state).unwrap();

        ok(&d.codex(&h3, &fh3, &["--uninstall", "--stage", "2"]));
        assert!(!h3.join("hooks.json").exists(), "live scaffolding deleted");
        assert!(!h3.join(STATE).exists());
        let un_op = d.rows("hook-ops")[0].0.clone();

        ok(&d.codex(&h3, &fh3, &["--revert", &un_op]));
        assert_eq!(
            fs::read_to_string(h3.join("hooks.json")).unwrap(),
            live_hooks,
            "revert re-creates live hooks.json byte-equal"
        );
        assert_eq!(fs::read_to_string(h3.join(STATE)).unwrap(), live_state);
        assert_eq!(cfg_bytes(&h3), c3);
    }

    // 5. REVERT REFUSES with a diff naming the part and the newest row touching it:
    //    owned group edited; state file hand-edited; skill deleted by owner;
    //    a later stage-3 op changed the state file (revert that first).
    #[test]
    fn test_05_revert_refuses_with_diff_naming_part_and_newest_row() {
        let d = TestDaemon::start();
        let fh0 = Scratch::new();
        ok(&d.ops_init(&fh0.root.join("fh"), &[]));

        // 5a: owned group edited.
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let c = cfg_bytes(&h);
        ok(&d.codex(&h, &fh, &["--hooks"]));
        let op1 = d.rows("hook-ops")[0].0.clone();
        let mut hv: Value =
            serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        hv["hooks"]["SessionStart"][0]["hooks"][0]["timeout"] = json!(99);
        fs::write(
            h.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();
        let before = tree_hash(&h);
        let o = d.codex(&h, &fh, &["--revert", &op1]);
        assert!(!o.status.success());
        let msg = text(&o);
        assert!(msg.contains("hooks.json") && msg.contains(&op1), "{msg}");
        assert_eq!(tree_hash(&h), before);
        assert_eq!(cfg_bytes(&h), c);

        // 5b: state file hand-edited.
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let c = cfg_bytes(&h);
        ok(&d.codex(&h, &fh, &["--hooks"]));
        let op2 = d.rows("hook-ops")[0].0.clone();
        fs::write(h.join(STATE), b"{\"version\":3,\"hand\":true}\n").unwrap();
        let before = tree_hash(&h);
        let o = d.codex(&h, &fh, &["--revert", &op2]);
        assert!(!o.status.success());
        let msg = text(&o);
        assert!(msg.contains(STATE) && msg.contains(&op2), "{msg}");
        assert_eq!(tree_hash(&h), before);
        assert_eq!(cfg_bytes(&h), c);

        // 5c: skill deleted by owner.
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let c = cfg_bytes(&h);
        ok(&d.codex(&h, &fh, &[]));
        let op3 = d.rows("hook-ops")[0].0.clone();
        fs::remove_file(h.join("skills/learn/SKILL.md")).unwrap();
        let before = tree_hash(&h);
        let o = d.codex(&h, &fh, &["--revert", &op3]);
        assert!(!o.status.success());
        let msg = text(&o);
        assert!(
            msg.contains("skills/learn/SKILL.md") && msg.contains(&op3),
            "{msg}"
        );
        assert_eq!(tree_hash(&h), before);
        assert_eq!(cfg_bytes(&h), c);

        // 5d: later stage-3 op changed the state file -> names the stage-3 op ("revert that first").
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let c = cfg_bytes(&h);
        ok(&d.codex(&h, &fh, &["--hooks"]));
        let op_s2 = d.rows("hook-ops")[0].0.clone();
        let s2_state = fs::read(h.join(STATE)).unwrap();
        let s3_state = b"{\"version\":3,\"created_hooks_json\":true,\"stage3\":true}\n";
        fs::write(h.join(STATE), s3_state).unwrap();
        let stage3_id = "99ZZZZZZZZZZZZZZZZZZZZZZZZ"; // lexicographically newest
        let target = fs::canonicalize(&h).unwrap().to_string_lossy().into_owned();
        d.put_synthetic_row(
            "hook-ops",
            stage3_id,
            json!({
                "harness": "codex",
                "target": target,
                "argv": "[\"braind\",\"install\",\"codex\",\"--stop-hook\"]",
                "op": "install",
                "stage": "3",
                "status": "done",
                "abandoned": false,
                "reverts": null,
                "parts": json!({
                    STATE: {
                        "pre": sha(&s2_state),
                        "planned": sha(s3_state),
                        "post": sha(s3_state)
                    }
                }).to_string(),
                "inverse": "{}",
                "forward": "{}",
                "trust_seen": "{}",
                "summary": "stage 3 stop hook"
            }),
        );
        let before = tree_hash(&h);
        let o = d.codex(&h, &fh, &["--revert", &op_s2]);
        assert!(!o.status.success());
        let msg = text(&o);
        assert!(
            msg.contains(STATE) && msg.contains(stage3_id),
            "must name state file and newest stage-3 row: {msg}"
        );
        assert_eq!(tree_hash(&h), before);
        assert_eq!(cfg_bytes(&h), c);
    }

    // 6. R4-3: manifest naming digest-matching skills/old-skill/notes.md and agents/old-agent.toml
    //    (outside today's payload); recorded --uninstall --stage 1 deletes them and lists their
    //    pre digests; revert restores the ten payload files and lists the two as not restorable.
    #[test]
    fn test_06_r4_3_old_manifest_entries_and_partial_restore() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        ok(&d.codex(&h, &fh, &[]));
        let old1 = "skills/old-skill/notes.md";
        let old2 = "agents/old-agent.toml";
        let old1_bytes = b"old skill notes\n";
        let old2_bytes = b"name = \"old\"\n";
        fs::create_dir_all(h.join("skills/old-skill")).unwrap();
        fs::write(h.join(old1), old1_bytes).unwrap();
        fs::write(h.join(old2), old2_bytes).unwrap();
        let mut mval = manifest(&h);
        mval["files"][old1] = sha(old1_bytes).into();
        mval["files"][old2] = sha(old2_bytes).into();
        fs::write(
            h.join(MANIFEST),
            serde_json::to_string_pretty(&mval).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "1"]));
        assert!(!h.join(old1).exists());
        assert!(!h.join(old2).exists());
        assert!(!h.join("skills/learn/SKILL.md").exists());
        assert!(!h.join(MANIFEST).exists());

        let (un_id, un_body) = d.rows("hook-ops")[0].clone();
        let parts: Value = serde_json::from_str(un_body["parts"].as_str().unwrap()).unwrap();
        assert_eq!(parts[old1]["pre"], sha(old1_bytes));
        assert_eq!(parts[old2]["pre"], sha(old2_bytes));

        let rev = d.codex(&h, &fh, &["--revert", &un_id]);
        ok(&rev);
        let out = text(&rev);
        assert!(
            out.contains(old1) && out.contains("not restorable"),
            "{out}"
        );
        assert!(out.contains(old2), "{out}");
        for (rel, bytes) in payload() {
            assert_eq!(fs::read(h.join(&rel)).unwrap(), bytes, "{rel} restored");
        }
        assert!(!h.join(old1).exists());
        assert!(!h.join(old2).exists());
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }

    // 7. OFFLINE + LIVE: daemon down -> --uninstall --stage 2 --offline removes owned slot,
    //    prints the row JSON; next recorded install succeeds. F3 MIXED ENVIRONMENT:
    //    BRAIND_INSTALL_PASSWD_HOME=P, HOME=<scratch>, CODEX_HOME=P/.codex (and symlink alias):
    //    --unrecorded and --ops-brain X refuse; P/.codex unchanged; X has no row.
    #[test]
    fn test_07_offline_uninstall_and_f3_live_guard() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        // Install with a foreign group present so offline uninstall removes only the owned slot.
        fs::write(
            h.join("hooks.json"),
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/keep.sh"}]}]}}"#,
        )
        .unwrap();
        ok(&d.codex(&h, &fh, &["--hooks"]));

        // Daemon down: point BRAIND_HOME at unreachable port.
        let dead = s.root.join("dead-braind");
        fs::create_dir_all(&dead).unwrap();
        fs::write(
            dead.join("config.toml"),
            "[daemon]\nbind=\"127.0.0.1\"\nport=1\n",
        )
        .unwrap();
        fs::write(dead.join("token"), "tok").unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("HOME", &fh)
            .env("CODEX_HOME", &h)
            .env("BRAIND_HOME", &dead)
            .args([
                "install",
                "codex",
                "--uninstall",
                "--stage",
                "2",
                "--offline",
            ])
            .output()
            .unwrap();
        ok(&o);
        let stdout = String::from_utf8_lossy(&o.stdout);
        let json_start = stdout.find('{').expect("offline prints row JSON");
        let row_json: Value = serde_json::from_str(&stdout[json_start..]).unwrap();
        assert_eq!(row_json["op"], "uninstall");
        assert_eq!(row_json["status"], "done");
        let hv: Value = serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        assert_eq!(session_start_commands(&hv), ["/tools/keep.sh"]);

        // Next recorded install succeeds against the running daemon.
        ok(&d.codex(&h, &fh, &["--hooks"]));
        assert_eq!(cfg_bytes(&h), orig_cfg);

        // F3 MIXED ENVIRONMENT: BRAIND_INSTALL_PASSWD_HOME=P, HOME=<scratch>, CODEX_HOME=P/.codex
        // and a symlinked alias of it -> --unrecorded and --ops-brain X refuse!
        let f3_dir = Scratch::new();
        let p_home = f3_dir.root.join("passwd-home");
        let p_codex = p_home.join(".codex");
        fs::create_dir_all(&p_codex).unwrap();
        fs::write(p_codex.join("config.toml"), "model = \"live\"\n").unwrap();
        let alias = f3_dir.root.join("codex-alias");
        std::os::unix::fs::symlink(&p_codex, &alias).unwrap();
        let scratch_home = f3_dir.root.join("scratch-home");
        ok(&d.ops_init(&scratch_home, &["--ops-brain", "scratch-x"]));

        let before = tree_hash(&p_codex);
        let live_cfg = cfg_bytes(&p_codex);
        for target in [&p_codex, &alias] {
            for extra in [&["--unrecorded"][..], &["--ops-brain", "scratch-x"][..]] {
                let o = d
                    .cmd(target, &scratch_home)
                    .env("BRAIND_INSTALL_PASSWD_HOME", &p_home)
                    .args(["install", "codex"])
                    .args(extra)
                    .output()
                    .unwrap();
                assert!(
                    !o.status.success(),
                    "live target {:?} must refuse {:?}: {}",
                    target,
                    extra,
                    text(&o)
                );
                assert_eq!(tree_hash(&p_codex), before, "live tree untouched");
                assert_eq!(cfg_bytes(&p_codex), live_cfg);
            }
        }
        assert!(
            d.rows("scratch-x").is_empty(),
            "ops-brain X must have zero rows after live refusal"
        );
    }

    // 8. NO FOREIGN CONTENT: config.toml secret and foreign hooks.json SENTINEL_FOREIGN
    //    never appear in any row. F2: v2 state with protected or group_base refuses before begun.
    #[test]
    fn test_08_no_foreign_content_and_f2_refusal() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        fs::create_dir_all(&h).unwrap();
        fs::write(
            h.join("config.toml"),
            "[mcp_servers.x.env]\nTOKEN = \"s3cret\"\n",
        )
        .unwrap();
        fs::write(
            h.join("hooks.json"),
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"SENTINEL_FOREIGN"}]}]}}"#,
        )
        .unwrap();
        let orig_cfg = cfg_bytes(&h);

        ok(&d.codex(&h, &fh, &["--hooks"]));
        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "2"]));
        let un_id = d.rows("hook-ops")[0].0.clone();
        ok(&d.codex(&h, &fh, &["--revert", &un_id]));
        assert_eq!(cfg_bytes(&h), orig_cfg);

        for (k, body) in d.rows("hook-ops") {
            let dump = body.to_string();
            assert!(
                !dump.contains("s3cret"),
                "secret leaked into row {k}: {dump}"
            );
            assert!(
                !dump.contains("SENTINEL_FOREIGN"),
                "foreign hook leaked into row {k}: {dump}"
            );
        }

        // F2 subcase 1: v2 state with protected entry carrying SENTINEL_FOREIGN + group_base.
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        fs::create_dir_all(&h1).unwrap();
        fs::write(h1.join("config.toml"), "model = \"x\"\n").unwrap();
        fs::write(h1.join("hooks.json"), legacy_hooks(DESC_7E4F223)).unwrap();
        fs::write(
            h1.join(STATE),
            serde_json::to_string_pretty(&json!({
                "version": 2,
                "created_hooks_json": false,
                "settled": true,
                "installed": [{"script":"s.sh","stage":"2","event":"SessionStart","command":legacy_cmd()}],
                "protected": [{"hook":{"type":"command","command":"SENTINEL_FOREIGN"},"group_base":{"matcher":"startup"}}]
            }))
            .unwrap(),
        )
        .unwrap();
        let before1 = tree_hash(&h1);
        let c1 = cfg_bytes(&h1);
        let count_before = d.rows("hook-ops").len();
        let o1 = d.codex(&h1, &fh1, &["--hooks"]);
        assert!(!o1.status.success());
        assert!(
            text(&o1).contains("aside, then rerun") && !text(&o1).contains("install.sh"),
            "{}",
            text(&o1)
        );
        assert_eq!(tree_hash(&h1), before1);
        assert_eq!(cfg_bytes(&h1), c1);
        assert_eq!(
            d.rows("hook-ops").len(),
            count_before,
            "no row created on F2 refusal"
        );

        // F2 subcase 2: v2 installed entry with group_base {matcher: SENTINEL_FOREIGN}.
        let s2 = Scratch::new();
        let h2 = s2.home();
        let fh2 = s2.root.join("fh");
        fs::create_dir_all(&h2).unwrap();
        fs::write(h2.join("config.toml"), "model = \"x\"\n").unwrap();
        fs::write(h2.join("hooks.json"), legacy_hooks(DESC_7E4F223)).unwrap();
        fs::write(
            h2.join(STATE),
            serde_json::to_string_pretty(&json!({
                "version": 2,
                "created_hooks_json": false,
                "settled": true,
                "installed": [{"script":"s.sh","stage":"2","event":"SessionStart","command":legacy_cmd(),"group_base":{"matcher":"SENTINEL_FOREIGN"}}]
            }))
            .unwrap(),
        )
        .unwrap();
        let before2 = tree_hash(&h2);
        let c2 = cfg_bytes(&h2);
        let o2 = d.codex(&h2, &fh2, &["--hooks"]);
        assert!(!o2.status.success());
        assert!(
            text(&o2).contains("aside, then rerun") && !text(&o2).contains("install.sh"),
            "{}",
            text(&o2)
        );
        assert_eq!(tree_hash(&h2), before2);
        assert_eq!(cfg_bytes(&h2), c2);
        assert_eq!(
            d.rows("hook-ops").len(),
            count_before,
            "no row created on F2 refusal"
        );
    }

    // 9. TRUST: install, fake trust at K, --uninstall --stage 2, --revert <uninstall>:
    //    slot returns at (g,h), K untouched, trust_seen recorded.
    #[test]
    fn test_09_trust_seen_and_preserved() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);

        ok(&d.codex(&h, &fh, &["--hooks"]));
        let canon_hooks = fs::canonicalize(h.join("hooks.json")).unwrap();
        let k = format!("{}:session_start:0:0", canon_hooks.display());
        fs::write(
            h.join("config.toml"),
            format!("[hooks.state.{k:?}]\ntrusted_hash = \"sha256:cafebabe\"\n"),
        )
        .unwrap();
        let trust_cfg = cfg_bytes(&h);

        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "2"]));
        assert_eq!(
            cfg_bytes(&h),
            trust_cfg,
            "uninstall never touches config.toml"
        );
        let (un_id, un_body) = d.rows("hook-ops")[0].clone();
        let ts_un: Value = serde_json::from_str(un_body["trust_seen"].as_str().unwrap()).unwrap();
        assert_eq!(ts_un[&k]["trusted_hash"], "sha256:cafebabe");

        let rev = d.codex(&h, &fh, &["--revert", &un_id]);
        ok(&rev);
        assert!(
            text(&rev).contains("/hooks"),
            "revert restoring slot prints /hooks"
        );
        let hv: Value = serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        assert_eq!(hv["hooks"]["SessionStart"][0]["hooks"][0]["command"], m());
        assert_eq!(cfg_bytes(&h), trust_cfg, "revert never touches config.toml");
        let (_, rev_body) = d.rows("hook-ops")[0].clone();
        let ts_rev: Value = serde_json::from_str(rev_body["trust_seen"].as_str().unwrap()).unwrap();
        assert_eq!(ts_rev[&k]["trusted_hash"], "sha256:cafebabe");
    }

    // 10. REAL I/O ERROR (chmod 0555 on third payload skill dir; skip as root):
    //     install exits non-zero, row `begun`, manifest partial; chmod back;
    //     rerun finishes the same row.
    #[test]
    fn test_10_real_io_error_recovery() {
        use std::os::unix::fs::MetadataExt;
        if fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0) == 0 {
            return; // skip as root (chmod 0555 does not block root writes)
        }
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        // 3rd payload skill in PAYLOAD order is skills/create-skill.
        let blocked_dir = h.join("skills/create-skill");
        fs::create_dir_all(&blocked_dir).unwrap();
        fs::set_permissions(&blocked_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let o = d.codex(&h, &fh, &[]);
        assert!(!o.status.success(), "chmod 0555 must fail install");
        let rows = d.rows("hook-ops");
        assert_eq!(rows.len(), 1);
        let op_id = rows[0].0.clone();
        assert_eq!(rows[0].1["status"], "begun");
        let m_partial = manifest(&h);
        assert_eq!(
            m_partial["files"].as_object().unwrap().len(),
            2,
            "partial manifest holds the 2 files that landed: {m_partial}"
        );

        // Restore permissions and rerun.
        fs::set_permissions(&blocked_dir, fs::Permissions::from_mode(0o755)).unwrap();
        ok(&d.codex(&h, &fh, &[]));
        let rows2 = d.rows("hook-ops");
        assert_eq!(rows2.len(), 1, "same row settled");
        assert_eq!(rows2[0].0, op_id);
        assert_eq!(rows2[0].1["status"], "done");
        assert_eq!(manifest(&h)["files"].as_object().unwrap().len(), 12);
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }

    // 11. F8 THIRD VALUE: stage-2 --uninstall faulted after k=1; owner re-adds managed
    //     SessionStart group with edited timeout -> rerun refuses naming --abandon, row & tree
    //     unchanged; re-adding it UNEDITED (slice = pre) -> --abandon refuses naming argv,
    //     rerun removes it and finishes; --abandon on edited case -> row done, abandoned,
    //     edit untouched; --revert <op> then refuses.
    #[test]
    fn test_11_f8_third_value_and_abandon() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        // Install stage 2 (with a foreign group so hooks.json stays on uninstall).
        fs::write(
            h.join("hooks.json"),
            r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"/tools/f.sh"}]}]}}"#,
        )
        .unwrap();
        ok(&d.codex(&h, &fh, &["--hooks"]));

        // Fault --uninstall --stage 2 after k=1 (hooks.json written, state still present).
        let o = d.codex_fault(&h, &fh, &["--uninstall", "--stage", "2"], 1);
        assert!(!o.status.success());
        let op1 = d.rows("hook-ops")[0].0.clone();
        assert_eq!(d.rows("hook-ops")[0].1["status"], "begun");
        assert!(h.join(STATE).exists());

        // Owner re-adds the managed SessionStart group with an EDITED timeout.
        let edited_hooks = serde_json::to_string_pretty(&json!({
            "hooks": {
                "SessionStart": [
                    {"hooks": [{"type": "command", "command": "/tools/f.sh"}]},
                    {"hooks": [{"type": "command", "command": m(), "timeout": 42}]}
                ]
            }
        }))
        .unwrap()
            + "\n";
        fs::write(h.join("hooks.json"), &edited_hooks).unwrap();
        let before_refuse = tree_hash(&h);
        let r = d.codex(&h, &fh, &["--uninstall", "--stage", "2"]);
        assert!(!r.status.success(), "third value must refuse");
        let msg = text(&r);
        assert!(
            msg.contains("--abandon") && msg.contains("hooks.json"),
            "{msg}"
        );
        assert_eq!(tree_hash(&h), before_refuse);
        assert_eq!(d.rows("hook-ops")[0].1["status"], "begun");

        // Owner replaces it UNEDITED (slice == pre):
        let unedited_hooks = serde_json::to_string_pretty(&json!({
            "hooks": {
                "SessionStart": [
                    {"hooks": [{"type": "command", "command": "/tools/f.sh"}]},
                    {"hooks": [{"type": "command", "command": m()}]}
                ]
            }
        }))
        .unwrap()
            + "\n";
        fs::write(h.join("hooks.json"), &unedited_hooks).unwrap();
        // --abandon on a row with NO third-value part refuses naming the argv.
        let before_ab = tree_hash(&h);
        let ab_ref = d.codex(&h, &fh, &["--abandon", &op1]);
        assert!(
            !ab_ref.status.success(),
            "abandon without third-value part must refuse"
        );
        assert!(
            text(&ab_ref).contains("braind install codex --uninstall --stage 2"),
            "{}",
            text(&ab_ref)
        );
        assert_eq!(tree_hash(&h), before_ab);
        assert_eq!(d.rows("hook-ops")[0].1["status"], "begun");

        // Re-run removes it and finishes the SAME row `done`.
        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "2"]));
        assert_eq!(d.rows("hook-ops")[0].0, op1);
        assert_eq!(d.rows("hook-ops")[0].1["status"], "done");
        assert!(!h.join(STATE).exists());
        let hv: Value = serde_json::from_slice(&fs::read(h.join("hooks.json")).unwrap()).unwrap();
        assert_eq!(session_start_commands(&hv), ["/tools/f.sh"]);

        // Now repeat the edited case and run --abandon <op2>.
        ok(&d.codex(&h, &fh, &["--hooks"]));
        let o = d.codex_fault(&h, &fh, &["--uninstall", "--stage", "2"], 1);
        assert!(!o.status.success());
        let op2 = d.rows("hook-ops")[0].0.clone();
        fs::write(h.join("hooks.json"), &edited_hooks).unwrap();
        let before_ab2 = tree_hash(&h);

        ok(&d.codex(&h, &fh, &["--abandon", &op2]));
        assert_eq!(
            tree_hash(&h),
            before_ab2,
            "abandon writes no target; edit untouched"
        );
        let (k2, b2) = d.rows("hook-ops")[0].clone();
        assert_eq!(k2, op2);
        assert_eq!(b2["status"], "done");
        assert_eq!(b2["abandoned"], true);

        // --revert <op2> then refuses.
        let rev = d.codex(&h, &fh, &["--revert", &op2]);
        assert!(!rev.status.success(), "revert of abandoned op must refuse");
        assert_eq!(tree_hash(&h), before_ab2);
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }
}

// ---------------------------------------------------------------------------
// Stage 3: `braind install codex --stop-hook`, `--uninstall --stage 3`, and
// full bare `--uninstall` (stages 3, 2, 1 as one convergent recorded op).
// Contracts: 01M900EEEANZD7NEJG92RK5C30 rev 5, 01M8ZTGS8BNSVKGFXT50WRKDDB rev 3,
// 01M8ZTH4TFBPZ2S3RCKP1R6CEE rev 5, 01M8ZWZWS63X749WW7GEJHMKR8 rev 10.
// ---------------------------------------------------------------------------
mod stage3 {
    use super::recorded::{cfg_bytes, seed_state_b, TestDaemon};
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn tree_hash_without_cfg_and_lock(dir: &Path) -> Option<String> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if matches!(
                    p.file_name().and_then(|n| n.to_str()),
                    Some(".braind-install.lock" | "config.toml")
                ) {
                    continue;
                }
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

    fn stop_commands(v: &Value) -> Vec<String> {
        v["hooks"]["Stop"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
            .filter_map(|h| h["command"].as_str().map(String::from))
            .collect()
    }

    fn target_rows(d: &TestDaemon, h: &Path) -> Vec<(String, Value)> {
        let canon = fs::canonicalize(h)
            .unwrap_or_else(|_| h.to_path_buf())
            .to_string_lossy()
            .into_owned();
        d.rows("hook-ops")
            .into_iter()
            .filter(|(_, b)| b["target"] == canon)
            .collect()
    }

    // 1. Install on a stage-2 home appends one owned Stop group last;
    //    SessionStart untouched; rerun no-op.
    #[test]
    fn test_01_install_on_stage2_home_appends_stop_and_rerun_is_noop() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        ok(&d.codex(&h, &fh, &["--hooks"]));
        let ss_before = read_json(&h.join("hooks.json"))["hooks"]["SessionStart"].clone();

        let out = d.codex(&h, &fh, &["--stop-hook"]);
        ok(&out);
        assert!(text(&out).contains("/hooks"), "prints /hooks trust step");
        let hv = read_json(&h.join("hooks.json"));
        assert_eq!(
            hv["hooks"]["SessionStart"], ss_before,
            "SessionStart untouched"
        );
        assert_eq!(
            hv["hooks"]["Stop"],
            json!([{"hooks": [{"type": "command", "command": m_stop()}]}]),
            "one owned Stop group appended last"
        );
        let st = read_json(&h.join(STATE));
        assert_eq!(st["version"], 3);
        assert_eq!(st["created_hooks_json"], true);
        assert_eq!(st["commands"], json!([m()]));
        assert_eq!(st["stop_commands"], json!([m_stop()]));
        assert_eq!(
            st["installed_sha256"],
            sha(&fs::read(h.join("hooks.json")).unwrap())
        );
        assert_eq!(cfg_bytes(&h), orig_cfg);

        // Rerun is a no-op (tree unchanged, no new row).
        let before_rerun = tree_hash(&h);
        let rows_before = target_rows(&d, &h).len();
        ok(&d.codex(&h, &fh, &["--stop-hook"]));
        assert_eq!(
            tree_hash(&h),
            before_rerun,
            "rerun no-op leaves tree unchanged"
        );
        assert_eq!(
            target_rows(&d, &h).len(),
            rows_before,
            "rerun no-op records no new row"
        );
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }

    // 2. A foreign Stop group before/after ours keeps value and order;
    //    --uninstall --stage 3 removes only ours (`{"hooks":[]}` if not last); stage 2 stays.
    #[test]
    fn test_02_foreign_stop_groups_preserve_order_and_stage3_uninstall_keeps_stage2() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        // 2a: Foreign Stop BEFORE ours -> ours is last -> popped on uninstall.
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        seed_state_b(&h1);
        let orig_cfg1 = cfg_bytes(&h1);
        let foreign_raw = r#"{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "timeout": 7,
            "command": "/tools/stop-before.sh",
            "type": "command"
          }
        ]
      }
    ]
  }

}
"#;
        fs::write(h1.join("hooks.json"), foreign_raw).unwrap();
        ok(&d.codex(&h1, &fh1, &["--hooks"]));
        ok(&d.codex(&h1, &fh1, &["--stop-hook"]));

        let raw_after = fs::read_to_string(h1.join("hooks.json")).unwrap();
        let t_pos = raw_after.find("\"timeout\": 7").unwrap();
        let c_pos = raw_after.find("/tools/stop-before.sh").unwrap();
        assert!(
            t_pos < c_pos,
            "foreign Stop field order preserved: {raw_after}"
        );
        let hv = read_json(&h1.join("hooks.json"));
        assert_eq!(stop_commands(&hv), ["/tools/stop-before.sh", &m_stop()]);

        ok(&d.codex(&h1, &fh1, &["--uninstall", "--stage", "3"]));
        let hv = read_json(&h1.join("hooks.json"));
        assert_eq!(stop_commands(&hv), ["/tools/stop-before.sh"]);
        assert_eq!(hv["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(session_start_commands(&hv), [m()], "stage 2 stays");
        let st = read_json(&h1.join(STATE));
        assert_eq!(st["commands"], json!([m()]));
        assert!(st.get("stop_commands").is_none());
        assert_eq!(cfg_bytes(&h1), orig_cfg1);

        // 2b: Foreign Stop BEFORE AND AFTER ours -> ours is NOT last -> replaced with `{"hooks":[]}`.
        let s2 = Scratch::new();
        let h2 = s2.home();
        let fh2 = s2.root.join("fh");
        seed_state_b(&h2);
        let orig_cfg2 = cfg_bytes(&h2);
        fs::write(h2.join("hooks.json"), foreign_raw).unwrap();
        ok(&d.codex(&h2, &fh2, &["--stop-hook"]));

        // Append a foreign Stop group after ours.
        let mut hv = read_json(&h2.join("hooks.json"));
        let foreign_after = json!({"hooks": [{"type": "command", "command": "/tools/stop-after.sh", "timeout": 12}]});
        hv["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(foreign_after.clone());
        fs::write(
            h2.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h2, &fh2, &["--uninstall", "--stage", "3"]));
        let hv = read_json(&h2.join("hooks.json"));
        let stop_groups = hv["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_groups.len(), 3, "slot indices preserved");
        assert_eq!(
            stop_groups[0]["hooks"][0]["command"],
            "/tools/stop-before.sh"
        );
        assert_eq!(
            stop_groups[1],
            json!({"hooks": []}),
            "empty slot left in middle"
        );
        assert_eq!(stop_groups[2], foreign_after, "foreign after kept");
        assert_eq!(session_start_commands(&hv), [m()], "stage 2 stays");
        assert!(h2.join("skills/learn/SKILL.md").exists(), "stage 1 stays");
        assert_eq!(cfg_bytes(&h2), orig_cfg2);
    }

    // 3. Two managed Stop candidates refuse; a matcher-group candidate is listed, never mutated.
    #[test]
    fn test_03_two_managed_stop_candidates_refuse_and_matcher_candidate_is_listed() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        // 3a: Two unfiltered managed Stop candidates refuse both install and uninstall.
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        seed_state_b(&h1);
        let orig_cfg1 = cfg_bytes(&h1);
        ok(&d.codex(&h1, &fh1, &["--hooks"]));
        let mut hv = read_json(&h1.join("hooks.json"));
        let owned = json!({"hooks": [{"type": "command", "command": m_stop()}]});
        hv["hooks"]["Stop"] = json!([owned.clone(), owned]);
        fs::write(
            h1.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        let before = tree_hash(&h1);
        let rows_before = target_rows(&d, &h1).len();
        for args in [&["--stop-hook"][..], &["--uninstall", "--stage", "3"][..]] {
            let o = d.codex(&h1, &fh1, args);
            assert!(
                !o.status.success(),
                "two Stop candidates must refuse: {args:?}"
            );
            assert_eq!(tree_hash(&h1), before, "tree unchanged on refusal");
            assert_eq!(target_rows(&d, &h1).len(), rows_before, "no row on refusal");
            assert_eq!(cfg_bytes(&h1), orig_cfg1);
        }

        // 3b: Matcher-group Stop candidate with no prior stage-3 install: listed, never mutated.
        let s2 = Scratch::new();
        let h2 = s2.home();
        let fh2 = s2.root.join("fh");
        seed_state_b(&h2);
        let orig_cfg2 = cfg_bytes(&h2);
        ok(&d.codex(&h2, &fh2, &["--hooks"]));
        let matcher_group =
            json!({"matcher": "end-turn", "hooks": [{"type": "command", "command": m_stop()}]});
        let mut hv = read_json(&h2.join("hooks.json"));
        hv["hooks"]["Stop"] = json!([matcher_group.clone()]);
        fs::write(
            h2.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        let o = d.codex(&h2, &fh2, &["--stop-hook"]);
        ok(&o);
        assert!(text(&o).contains("end-turn"), "lists matcher: {}", text(&o));
        let hv = read_json(&h2.join("hooks.json"));
        assert_eq!(
            hv["hooks"]["Stop"][0], matcher_group,
            "matcher group unmutated"
        );
        assert_eq!(
            hv["hooks"]["Stop"][1],
            json!({"hooks": [{"type": "command", "command": m_stop()}]})
        );

        let o = d.codex(&h2, &fh2, &["--uninstall", "--stage", "3"]);
        ok(&o);
        assert!(
            text(&o).contains("end-turn"),
            "lists matcher on uninstall: {}",
            text(&o)
        );
        let hv = read_json(&h2.join("hooks.json"));
        assert_eq!(hv["hooks"]["Stop"], json!([matcher_group]));
        assert_eq!(cfg_bytes(&h2), orig_cfg2);

        // 3c: User adds matcher to the sole installer-owned Stop group (prior stage 3 on record):
        //     --stop-hook refuses; --uninstall --stage 3 exits 0, lists matcher, changes nothing.
        let s3 = Scratch::new();
        let h3 = s3.home();
        let fh3 = s3.root.join("fh");
        seed_state_b(&h3);
        let orig_cfg3 = cfg_bytes(&h3);
        ok(&d.codex(&h3, &fh3, &["--stop-hook"]));
        let mut hv = read_json(&h3.join("hooks.json"));
        hv["hooks"]["Stop"][0]["matcher"] = "custom-stop".into();
        fs::write(
            h3.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();
        let before3 = tree_hash(&h3);
        let rows3 = target_rows(&d, &h3).len();
        let o = d.codex(&h3, &fh3, &["--stop-hook"]);
        assert!(
            !o.status.success(),
            "matcher on sole recorded Stop group must refuse"
        );
        assert!(text(&o).contains("matcher"), "{}", text(&o));
        assert_eq!(tree_hash(&h3), before3);
        assert_eq!(target_rows(&d, &h3).len(), rows3);

        let o = d.codex(&h3, &fh3, &["--uninstall", "--stage", "3"]);
        ok(&o);
        assert!(text(&o).contains("custom-stop"), "{}", text(&o));
        assert_eq!(tree_hash(&h3), before3);
        assert_eq!(cfg_bytes(&h3), orig_cfg3);
    }

    // 4. R4-2 FULL UNINSTALL: stage-1+2 home with a foreign SessionStart group and a foreign
    //    Stop group; --stop-hook; bare --uninstall: both owned slots, the ten payload files
    //    and the manifest entries gone; both foreign groups keep value and order; state per
    //    the stage-2 scaffolding rule. Bare --uninstall AGAIN: exit 0, tree unchanged, no row.
    //    Variant: two managed Stop candidates make bare --uninstall refuse with NOTHING removed.
    #[test]
    fn test_04_r4_2_full_uninstall_and_atomic_refusal_variant() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);
        let foreign_hooks = r#"{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "timeout": 5,
            "command": "/tools/foreign-ss.sh",
            "type": "command"
          }
        ]
      }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "timeout": 9,
            "command": "/tools/foreign-stop.sh",
            "type": "command"
          }
        ]
      }
    ]
  }
}
"#;
        fs::write(h.join("hooks.json"), foreign_hooks).unwrap();
        ok(&d.codex(&h, &fh, &["--hooks"]));
        ok(&d.codex(&h, &fh, &["--stop-hook"]));

        let rows_before = target_rows(&d, &h).len();
        ok(&d.codex(&h, &fh, &["--uninstall"]));
        let rows_after = target_rows(&d, &h);
        assert_eq!(rows_after.len(), rows_before + 1, "one recorded op row");
        assert_eq!(rows_after[0].1["op"], "uninstall");
        assert_eq!(rows_after[0].1["stage"], "1,2,3");
        assert_eq!(rows_after[0].1["status"], "done");

        // Both owned slots, the ten payload files, manifest, and state file gone; foreign kept.
        let raw = fs::read_to_string(h.join("hooks.json")).unwrap();
        assert!(raw.find("\"timeout\": 5").unwrap() < raw.find("/tools/foreign-ss.sh").unwrap());
        assert!(raw.find("\"timeout\": 9").unwrap() < raw.find("/tools/foreign-stop.sh").unwrap());
        let hv = read_json(&h.join("hooks.json"));
        assert_eq!(session_start_commands(&hv), ["/tools/foreign-ss.sh"]);
        assert_eq!(stop_commands(&hv), ["/tools/foreign-stop.sh"]);
        assert!(
            !h.join(STATE).exists(),
            "state retired per scaffolding rule"
        );
        assert!(!h.join(MANIFEST).exists(), "manifest gone");
        for (rel, _) in payload() {
            assert!(!h.join(&rel).exists(), "{rel} gone");
        }
        assert_eq!(cfg_bytes(&h), orig_cfg);

        // Bare --uninstall AGAIN: exit 0, tree unchanged, no row.
        let tree_after = tree_hash(&h);
        let rows_count = target_rows(&d, &h).len();
        ok(&d.codex(&h, &fh, &["--uninstall"]));
        assert_eq!(
            tree_hash(&h),
            tree_after,
            "second bare uninstall leaves tree unchanged"
        );
        assert_eq!(
            target_rows(&d, &h).len(),
            rows_count,
            "second bare uninstall records no row"
        );
        assert_eq!(cfg_bytes(&h), orig_cfg);

        // Variant: two managed Stop candidates make bare --uninstall refuse with NOTHING removed.
        let sv = Scratch::new();
        let hv_dir = sv.home();
        let fhv = sv.root.join("fh");
        seed_state_b(&hv_dir);
        let orig_cfg_v = cfg_bytes(&hv_dir);
        fs::write(hv_dir.join("hooks.json"), foreign_hooks).unwrap();
        ok(&d.codex(&hv_dir, &fhv, &["--stop-hook"]));
        let mut doc = read_json(&hv_dir.join("hooks.json"));
        doc["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(json!({"hooks": [{"type": "command", "command": m_stop()}]}));
        fs::write(
            hv_dir.join("hooks.json"),
            serde_json::to_string_pretty(&doc).unwrap() + "\n",
        )
        .unwrap();

        let before_v = tree_hash(&hv_dir);
        let rows_v = target_rows(&d, &hv_dir).len();
        let o = d.codex(&hv_dir, &fhv, &["--uninstall"]);
        assert!(
            !o.status.success(),
            "two Stop candidates must refuse bare --uninstall"
        );
        assert_eq!(tree_hash(&hv_dir), before_v, "NOTHING removed on refusal");
        assert_eq!(
            target_rows(&d, &hv_dir).len(),
            rows_v,
            "no row created on refusal"
        );
        assert!(hv_dir.join("skills/learn/SKILL.md").exists());
        assert_eq!(cfg_bytes(&hv_dir), orig_cfg_v);
    }

    // 5. R5-1 INTERRUPTED FULL UNINSTALL: same home; fault right after the hooks state-file
    //    update (and, as a property, after every write k); any other recorded op refuses naming
    //    `braind install codex --uninstall`; re-running bare `--uninstall` finishes the SAME row;
    //    then `--revert <that op>`: both registrations back at their slots, the v3 state with
    //    both lists, the ten payload files and manifest entries; both hooks.state keys untouched.
    #[test]
    fn test_05_r5_1_interrupted_full_uninstall_and_revert() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        let setup = |h: &Path, fh: &Path| -> (String, String, Vec<u8>) {
            fs::create_dir_all(h).unwrap();
            fs::write(
                h.join("hooks.json"),
                serde_json::to_string_pretty(&json!({
                    "hooks": {
                        "SessionStart": [{"hooks": [{"type": "command", "command": "/tools/f-ss.sh"}]}],
                        "Stop": [{"hooks": [{"type": "command", "command": "/tools/f-stop.sh"}]}]
                    }
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
            fs::write(h.join("config.toml"), "model = \"gpt-5\"\n").unwrap();
            ok(&d.codex(h, fh, &["--hooks"]));
            ok(&d.codex(h, fh, &["--stop-hook"]));
            let canon_hooks = fs::canonicalize(h.join("hooks.json")).unwrap();
            let k_ss = format!("{}:session_start:1:0", canon_hooks.display());
            let k_stop = format!("{}:stop:1:0", canon_hooks.display());
            let cfg = format!(
                "[hooks.state.{k_ss:?}]\ntrusted_hash = \"sha256:aaaa1111\"\n\n\
                 [hooks.state.{k_stop:?}]\ntrusted_hash = \"sha256:bbbb2222\"\n"
            );
            fs::write(h.join("config.toml"), &cfg).unwrap();
            (k_ss, k_stop, cfg.into_bytes())
        };

        // Uninterrupted reference run (hooks.json + state + 11 payload files + manifest = 14 writes).
        let ref_s = Scratch::new();
        let ref_h = ref_s.home();
        let ref_fh = ref_s.root.join("fh");
        let (_, _, ref_cfg) = setup(&ref_h, &ref_fh);
        ok(&d.codex(&ref_h, &ref_fh, &["--uninstall"]));
        let want_tree = tree_hash_without_cfg_and_lock(&ref_h);
        assert_eq!(cfg_bytes(&ref_h), Some(ref_cfg));

        const N_WRITES: usize = 14; // 1: hooks.json, 2: state file, 3..=13: 11 payload files, 14: manifest
        for k in 1..=N_WRITES {
            let s = Scratch::new();
            let h = s.home();
            let fh = s.root.join("fh");
            let (k_ss, k_stop, orig_cfg) = setup(&h, &fh);
            let pre_hooks = fs::read(h.join("hooks.json")).unwrap();
            let pre_state = fs::read(h.join(STATE)).unwrap();
            let pre_manifest = fs::read(h.join(MANIFEST)).unwrap();
            let before_rows = target_rows(&d, &h).len();

            // Fault after write k (k=2 is right after the state-file update/removal).
            let o = d.codex_fault(&h, &fh, &["--uninstall"], k);
            assert!(!o.status.success(), "k={k} should fault");
            let rows = target_rows(&d, &h);
            assert_eq!(rows.len(), before_rows + 1, "k={k} one begun row");
            let op_id = rows[0].0.clone();
            assert_eq!(rows[0].1["status"], "begun", "k={k} begun");

            // Any other recorded op refuses naming `braind install codex --uninstall`.
            let mid_tree = tree_hash(&h);
            let blk = d.codex(&h, &fh, &["--stop-hook"]);
            assert!(!blk.status.success(), "k={k} other op must refuse");
            let btxt = text(&blk);
            assert!(
                btxt.contains(&op_id) && btxt.contains("braind install codex --uninstall"),
                "k={k} refusal must name op and argv: {btxt}"
            );
            assert_eq!(tree_hash(&h), mid_tree, "k={k} refusal writes nothing");

            // Re-running bare --uninstall finishes the SAME row.
            ok(&d.codex(&h, &fh, &["--uninstall"]));
            let rows2 = target_rows(&d, &h);
            assert_eq!(rows2.len(), before_rows + 1, "k={k} same row");
            assert_eq!(rows2[0].0, op_id);
            assert_eq!(rows2[0].1["status"], "done");
            assert_eq!(
                tree_hash_without_cfg_and_lock(&h),
                want_tree,
                "k={k} matches uninterrupted"
            );
            let ts_un: Value =
                serde_json::from_str(rows2[0].1["trust_seen"].as_str().unwrap()).unwrap();
            assert_eq!(ts_un[&k_ss]["trusted_hash"], "sha256:aaaa1111");
            assert_eq!(ts_un[&k_stop]["trusted_hash"], "sha256:bbbb2222");

            // --revert <that op>: both registrations back at their slots, v3 state with both
            // lists, ten payload files and manifest entries, both hooks.state keys untouched.
            ok(&d.codex(&h, &fh, &["--revert", &op_id]));
            assert_eq!(
                fs::read(h.join("hooks.json")).unwrap(),
                pre_hooks,
                "k={k} hooks.json restored at exact slots"
            );
            let st_back = read_json(&h.join(STATE));
            assert_eq!(st_back["commands"], json!([m()]), "k={k} commands restored");
            assert_eq!(
                st_back["stop_commands"],
                json!([m_stop()]),
                "k={k} stop_commands restored"
            );
            assert_eq!(
                fs::read(h.join(STATE)).unwrap(),
                pre_state,
                "k={k} v3 state restored byte-equal"
            );
            for (rel, bytes) in payload() {
                assert_eq!(fs::read(h.join(&rel)).unwrap(), bytes, "k={k} {rel}");
            }
            assert_eq!(
                fs::read(h.join(MANIFEST)).unwrap(),
                pre_manifest,
                "k={k} manifest restored"
            );
            assert_eq!(
                cfg_bytes(&h),
                Some(orig_cfg),
                "k={k} config.toml (both hooks.state keys) untouched"
            );
        }
    }

    // 6. R5-3 EVENT SCOPE: on a stage-2 home the user adds an UNFILTERED Stop group whose
    //    command is exactly the registered SessionStart command M: --stop-hook appends its own
    //    Stop group and leaves the user's; --uninstall --stage 3 and bare --uninstall leave the
    //    user's Stop group value-equal (stage 3 never installed: bare uninstall removes only
    //    SessionStart and stage 1). Mirror: M_stop inside a foreign SessionStart group is
    //    untouched by every stage-2 op. A v2 state with a command also present under Stop:
    //    adoption owns only the SessionStart entry.
    #[test]
    fn test_06_r5_3_event_scoped_identities() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        // 6a: Stage-2 home + user unfiltered Stop group with command == M.
        //     First, with stage 3 NEVER installed: bare --uninstall removes only SessionStart & stage 1.
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        seed_state_b(&h1);
        let orig_cfg1 = cfg_bytes(&h1);
        ok(&d.codex(&h1, &fh1, &["--hooks"]));
        let user_stop_m = json!({"hooks": [{"type": "command", "command": m()}]});
        let mut hv = read_json(&h1.join("hooks.json"));
        hv["hooks"]["Stop"] = json!([user_stop_m.clone()]);
        fs::write(
            h1.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h1, &fh1, &["--uninstall"]));
        let hv = read_json(&h1.join("hooks.json"));
        assert!(
            session_start_commands(&hv).is_empty(),
            "SessionStart removed"
        );
        assert_eq!(
            hv["hooks"]["Stop"],
            json!([user_stop_m]),
            "user Stop group with command M preserved"
        );
        assert!(
            !h1.join("skills/learn/SKILL.md").exists(),
            "stage 1 removed"
        );
        assert_eq!(cfg_bytes(&h1), orig_cfg1);

        // 6b: Now install stage 2 + add user Stop group with command M + install --stop-hook ->
        //     appends M_stop leaving user's M; --uninstall --stage 3 and bare --uninstall leave user's M.
        let s2 = Scratch::new();
        let h2 = s2.home();
        let fh2 = s2.root.join("fh");
        seed_state_b(&h2);
        let orig_cfg2 = cfg_bytes(&h2);
        ok(&d.codex(&h2, &fh2, &["--hooks"]));
        let mut hv = read_json(&h2.join("hooks.json"));
        hv["hooks"]["Stop"] = json!([user_stop_m.clone()]);
        fs::write(
            h2.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h2, &fh2, &["--stop-hook"]));
        let hv = read_json(&h2.join("hooks.json"));
        assert_eq!(
            hv["hooks"]["Stop"][0], user_stop_m,
            "user Stop group untouched"
        );
        assert_eq!(
            hv["hooks"]["Stop"][1],
            json!({"hooks": [{"type": "command", "command": m_stop()}]})
        );

        ok(&d.codex(&h2, &fh2, &["--uninstall", "--stage", "3"]));
        let hv = read_json(&h2.join("hooks.json"));
        assert_eq!(hv["hooks"]["Stop"], json!([user_stop_m]));
        assert_eq!(session_start_commands(&hv), [m()]);

        ok(&d.codex(&h2, &fh2, &["--stop-hook"]));
        ok(&d.codex(&h2, &fh2, &["--uninstall"]));
        let hv = read_json(&h2.join("hooks.json"));
        assert!(session_start_commands(&hv).is_empty());
        assert_eq!(hv["hooks"]["Stop"], json!([user_stop_m]));
        assert!(!h2.join("skills/learn/SKILL.md").exists());
        assert_eq!(cfg_bytes(&h2), orig_cfg2);

        // 6c: Mirror: M_stop inside a foreign SessionStart group is untouched by every stage-2 op.
        let s3 = Scratch::new();
        let h3 = s3.home();
        let fh3 = s3.root.join("fh");
        seed_state_b(&h3);
        let orig_cfg3 = cfg_bytes(&h3);
        let foreign_ss_mstop = json!({"hooks": [{"type": "command", "command": m_stop()}]});
        fs::write(
            h3.join("hooks.json"),
            serde_json::to_string_pretty(&json!({
                "hooks": { "SessionStart": [foreign_ss_mstop.clone()] }
            }))
            .unwrap()
                + "\n",
        )
        .unwrap();
        ok(&d.codex(&h3, &fh3, &["--hooks"]));
        let hv = read_json(&h3.join("hooks.json"));
        assert_eq!(hv["hooks"]["SessionStart"][0], foreign_ss_mstop);
        assert_eq!(
            hv["hooks"]["SessionStart"][1],
            json!({"hooks": [{"type": "command", "command": m()}]})
        );
        ok(&d.codex(&h3, &fh3, &["--uninstall", "--stage", "2"]));
        let hv = read_json(&h3.join("hooks.json"));
        assert_eq!(hv["hooks"]["SessionStart"], json!([foreign_ss_mstop]));
        assert_eq!(cfg_bytes(&h3), orig_cfg3);

        // 6d: v2 state with a command also present under Stop: adoption owns ONLY SessionStart.
        let s4 = Scratch::new();
        let h4 = s4.home();
        let fh4 = s4.root.join("fh");
        seed_state_b(&h4);
        let orig_cfg4 = cfg_bytes(&h4);
        let v2_stop_group = json!({"hooks": [{"type": "command", "command": legacy_cmd()}]});
        let v2_hooks = serde_json::to_string_pretty(&json!({
            "hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": legacy_cmd()}]}],
                "Stop": [v2_stop_group.clone()]
            }
        }))
        .unwrap()
            + "\n";
        fs::write(h4.join("hooks.json"), &v2_hooks).unwrap();
        let v2_st = v2_active(false);
        fs::write(
            h4.join(STATE),
            serde_json::to_string_pretty(&v2_st).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h4, &fh4, &["--stop-hook"]));
        let hv = read_json(&h4.join("hooks.json"));
        assert_eq!(
            session_start_commands(&hv),
            [m()],
            "SessionStart adopted and rewritten"
        );
        assert_eq!(
            hv["hooks"]["Stop"][0], v2_stop_group,
            "v2 Stop entry NOT adopted"
        );
        assert_eq!(
            hv["hooks"]["Stop"][1],
            json!({"hooks": [{"type": "command", "command": m_stop()}]})
        );
        ok(&d.codex(&h4, &fh4, &["--uninstall"]));
        let hv = read_json(&h4.join("hooks.json"));
        assert!(session_start_commands(&hv).is_empty());
        assert_eq!(hv["hooks"]["Stop"], json!([v2_stop_group]));
        assert_eq!(cfg_bytes(&h4), orig_cfg4);
    }

    // 7. An interrupted stage-3 install and a real write error leave a `begun` row; re-running
    //    `--stop-hook` finishes it. F4: on a home WITHOUT hooks.json, `--stop-hook` faulted
    //    right after hooks.json is published (state not yet written): the rerun writes the row's
    //    `forward` state (v3 with `created_hooks_json: true`, `commands` and `stop_commands`),
    //    equal to an uninterrupted run's; the following bare `--uninstall` deletes hooks.json.
    #[test]
    fn test_07_interrupted_stage3_real_write_error_and_f4() {
        let d = TestDaemon::start();
        let fh_init = Scratch::new();
        ok(&d.ops_init(&fh_init.root.join("fh"), &[]));

        // 7a: Interrupted stage-3 install on stage-2 home (fault at k=1 -> hooks.json published).
        let s1 = Scratch::new();
        let h1 = s1.home();
        let fh1 = s1.root.join("fh");
        seed_state_b(&h1);
        let orig_cfg1 = cfg_bytes(&h1);
        ok(&d.codex(&h1, &fh1, &["--hooks"]));
        let o = d.codex_fault(&h1, &fh1, &["--stop-hook"], 1);
        assert!(!o.status.success());
        let op1 = target_rows(&d, &h1)[0].0.clone();
        assert_eq!(target_rows(&d, &h1)[0].1["status"], "begun");
        ok(&d.codex(&h1, &fh1, &["--stop-hook"]));
        assert_eq!(target_rows(&d, &h1)[0].0, op1);
        assert_eq!(target_rows(&d, &h1)[0].1["status"], "done");
        assert_eq!(
            read_json(&h1.join(STATE))["stop_commands"],
            json!([m_stop()])
        );
        assert_eq!(cfg_bytes(&h1), orig_cfg1);

        // 7b: Real write error (chmod 0555 on CODEX_HOME; skip as root).
        use std::os::unix::fs::MetadataExt;
        if fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(0) != 0 {
            let s2 = Scratch::new();
            let h2 = s2.home();
            let fh2 = s2.root.join("fh");
            seed_state_b(&h2);
            let orig_cfg2 = cfg_bytes(&h2);
            ok(&d.codex(&h2, &fh2, &["--hooks"]));

            fs::set_permissions(&h2, fs::Permissions::from_mode(0o555)).unwrap();
            let o = d.codex(&h2, &fh2, &["--stop-hook"]);
            fs::set_permissions(&h2, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                !o.status.success(),
                "chmod 0555 must cause real write error"
            );
            let rows = target_rows(&d, &h2);
            let op2 = rows[0].0.clone();
            assert_eq!(rows[0].1["status"], "begun");

            ok(&d.codex(&h2, &fh2, &["--stop-hook"]));
            let rows_done = target_rows(&d, &h2);
            assert_eq!(rows_done[0].0, op2, "same row finished");
            assert_eq!(rows_done[0].1["status"], "done");
            assert_eq!(
                stop_commands(&read_json(&h2.join("hooks.json"))),
                [m_stop()]
            );
            assert_eq!(
                read_json(&h2.join(STATE))["stop_commands"],
                json!([m_stop()])
            );
            assert_eq!(cfg_bytes(&h2), orig_cfg2);
        }

        // 7c: F4 on a home WITHOUT hooks.json:
        //     Uninterrupted reference run (stage 1 already landed so write 1 = hooks.json, write 2 = state).
        let s_ref = Scratch::new();
        let h_ref = s_ref.home();
        let fh_ref = s_ref.root.join("fh");
        seed_state_b(&h_ref);
        ok(&d.codex(&h_ref, &fh_ref, &[]));
        ok(&d.codex(&h_ref, &fh_ref, &["--stop-hook"]));
        let ref_state_bytes = fs::read(h_ref.join(STATE)).unwrap();

        let s3 = Scratch::new();
        let h3 = s3.home();
        let fh3 = s3.root.join("fh");
        seed_state_b(&h3);
        let orig_cfg3 = cfg_bytes(&h3);
        ok(&d.codex(&h3, &fh3, &[]));
        assert!(!h3.join("hooks.json").exists());

        let o = d.codex_fault(&h3, &fh3, &["--stop-hook"], 1);
        assert!(!o.status.success());
        assert!(
            h3.join("hooks.json").exists(),
            "hooks.json published at k=1"
        );
        assert!(!h3.join(STATE).exists(), "state not yet written at k=1");
        let op3 = target_rows(&d, &h3)[0].0.clone();
        assert_eq!(target_rows(&d, &h3)[0].1["status"], "begun");

        ok(&d.codex(&h3, &fh3, &["--stop-hook"]));
        assert_eq!(target_rows(&d, &h3)[0].0, op3);
        assert_eq!(target_rows(&d, &h3)[0].1["status"], "done");
        let st_bytes = fs::read(h3.join(STATE)).unwrap();
        assert_eq!(
            st_bytes, ref_state_bytes,
            "F4: settled state must equal uninterrupted run's state"
        );
        let st = read_json(&h3.join(STATE));
        assert_eq!(st["created_hooks_json"], true);
        assert_eq!(st["commands"], json!([m()]));
        assert_eq!(st["stop_commands"], json!([m_stop()]));

        // Following bare --uninstall deletes hooks.json!
        ok(&d.codex(&h3, &fh3, &["--uninstall"]));
        assert!(
            !h3.join("hooks.json").exists(),
            "F4: bare --uninstall deletes hooks.json"
        );
        assert!(!h3.join(STATE).exists());
        assert!(!h3.join(MANIFEST).exists());
        assert_eq!(cfg_bytes(&h3), orig_cfg3);
    }

    // 8. F8 THIRD VALUE: `--uninstall --stage 3` faulted after hooks.json; the owner re-adds
    //    the managed Stop group with an edited timeout: the rerun refuses naming
    //    `braind install codex --abandon <op>`, row and tree unchanged; re-added UNEDITED
    //    (slice = pre) the rerun removes it and finishes.
    #[test]
    fn test_08_f8_third_value_stage3_uninstall() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let h = s.home();
        let fh = s.root.join("fh");
        ok(&d.ops_init(&fh, &[]));
        seed_state_b(&h);
        let orig_cfg = cfg_bytes(&h);

        fs::write(
            h.join("hooks.json"),
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"/tools/f-stop.sh"}]}]}}"#,
        )
        .unwrap();
        ok(&d.codex(&h, &fh, &["--stop-hook"]));

        // Fault --uninstall --stage 3 after k=1 (hooks.json written, state still has stop_commands).
        let o = d.codex_fault(&h, &fh, &["--uninstall", "--stage", "3"], 1);
        assert!(!o.status.success());
        let op_id = target_rows(&d, &h)[0].0.clone();
        assert_eq!(target_rows(&d, &h)[0].1["status"], "begun");
        assert_eq!(
            read_json(&h.join(STATE))["stop_commands"],
            json!([m_stop()]),
            "state not yet updated at k=1"
        );

        // Owner re-adds the managed Stop group with an EDITED timeout.
        let mut hv = read_json(&h.join("hooks.json"));
        hv["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(json!({"hooks": [{"type": "command", "command": m_stop(), "timeout": 42}]}));
        fs::write(
            h.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        let before_refuse = tree_hash(&h);
        let r = d.codex(&h, &fh, &["--uninstall", "--stage", "3"]);
        assert!(!r.status.success(), "third value must refuse");
        let msg = text(&r);
        let expect_abandon = format!("braind install codex --abandon {op_id}");
        assert!(
            msg.contains(&expect_abandon) && msg.contains("hooks.json"),
            "must name `{expect_abandon}` and hooks.json: {msg}"
        );
        assert_eq!(tree_hash(&h), before_refuse, "tree unchanged on refusal");
        assert_eq!(target_rows(&d, &h)[0].1["status"], "begun");

        // Re-added UNEDITED (slice == pre): rerun removes it and finishes the SAME row.
        let mut hv = read_json(&h.join("hooks.json"));
        hv["hooks"]["Stop"][1] = json!({"hooks": [{"type": "command", "command": m_stop()}]});
        fs::write(
            h.join("hooks.json"),
            serde_json::to_string_pretty(&hv).unwrap() + "\n",
        )
        .unwrap();

        ok(&d.codex(&h, &fh, &["--uninstall", "--stage", "3"]));
        let rows_done = target_rows(&d, &h);
        assert_eq!(rows_done[0].0, op_id, "same row finished");
        assert_eq!(rows_done[0].1["status"], "done");
        let hv = read_json(&h.join("hooks.json"));
        assert_eq!(stop_commands(&hv), ["/tools/f-stop.sh"]);
        assert_eq!(session_start_commands(&hv), [m()], "stage 2 stays");
        let st = read_json(&h.join(STATE));
        assert_eq!(st["commands"], json!([m()]));
        assert!(st.get("stop_commands").is_none());
        assert_eq!(cfg_bytes(&h), orig_cfg);
    }

    #[test]
    fn help_flags_exit_zero_and_list_stage3_and_ops_init_usage() {
        for flag in ["--help", "-h"] {
            let o = Command::new(env!("CARGO_BIN_EXE_braind"))
                .args(["install", "codex", flag])
                .output()
                .unwrap();
            ok(&o);
            let out = String::from_utf8_lossy(&o.stdout);
            for tok in [
                "--stop-hook",
                "--revert",
                "--offline",
                "--unrecorded",
                "--ops-brain",
                "--stage 1|2|3",
            ] {
                assert!(out.contains(tok), "codex {flag} missing {tok}: {out}");
            }
            let o2 = Command::new(env!("CARGO_BIN_EXE_braind"))
                .args(["install", "ops-init", flag])
                .output()
                .unwrap();
            ok(&o2);
            let out2 = String::from_utf8_lossy(&o2.stdout);
            assert!(
                out2.contains("braind install ops-init") && out2.contains("--ops-brain"),
                "ops-init {flag}: {out2}"
            );
        }
    }

    #[test]
    fn fresh_stage1_codex_install_requires_ops_init_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join(".codex");
        let fake_home = dir.path().join("home");
        fs::create_dir_all(&codex_home).unwrap();
        fs::create_dir_all(&fake_home).unwrap();
        let d = TestDaemon::start();

        let o = d.codex(&codex_home, &fake_home, &[]);
        assert!(!o.status.success(), "fresh codex install must refuse before ops-init");
        assert!(text(&o).contains("ops-init"), "{}", text(&o));

        ok(&d.ops_init(&fake_home, &[]));
        ok(&d.codex(&codex_home, &fake_home, &[]));
        ok(&d.ops_init(&fake_home, &[]));
        ok(&d.codex(&codex_home, &fake_home, &[]));
        assert!(codex_home.join("agents/braind-agent.toml").is_file());
    }

    fn group(command: &str) -> Value {
        json!({ "hooks": [{ "type": "command", "command": command }] })
    }

    /// Append a group under `event`, creating hooks.json when absent.
    fn append_group(home: &Path, event: &str, command: &str) {
        let path = home.join("hooks.json");
        fs::create_dir_all(home).unwrap();
        let mut doc: Value = fs::read(&path)
            .map(|b| serde_json::from_slice(&b).unwrap())
            .unwrap_or_else(|_| json!({ "hooks": {} }));
        if doc["hooks"][event].is_null() {
            doc["hooks"][event] = json!([]);
        }
        doc["hooks"][event]
            .as_array_mut()
            .unwrap()
            .push(group(command));
        fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    }

    #[test]
    fn a_hooks_json_edit_after_planning_is_refused_and_the_rerun_keeps_it() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let (h, fh) = (s.home(), s.root.join("fh"));
        ok(&d.ops_init(&fh, &[]));
        append_group(&h, "Stop", "echo mine");

        let edit_home = h.clone();
        d.once_journalled(move || append_group(&edit_home, "Stop", "echo added-meanwhile"));
        let o = d.codex(&h, &fh, &["--hooks"]);
        assert!(!o.status.success(), "{}", text(&o));
        assert!(
            text(&o).contains("hooks.json changed") && text(&o).contains("rerun"),
            "{}",
            text(&o)
        );
        let doc = read_json(&h.join("hooks.json"));
        assert_eq!(
            doc["hooks"]["Stop"],
            json!([group("echo mine"), group("echo added-meanwhile")])
        );
        assert!(doc["hooks"]["SessionStart"].is_null(), "{doc}");
        assert!(!h.join(STATE).exists());
        // The refused stage is off the journal; the files that did land stay
        // on it, so they can still be reverted.
        let (_, row) = target_rows(&d, &h).remove(0);
        assert_eq!(row["status"], "done");
        assert!(!row["parts"].as_str().unwrap().contains("hooks.json"));

        ok(&d.codex(&h, &fh, &["--hooks"]));
        let doc = read_json(&h.join("hooks.json"));
        assert_eq!(doc["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(doc["hooks"]["SessionStart"], json!([group(&m())]));
    }

    #[test]
    fn a_hooks_json_created_after_planning_is_refused_and_left_alone() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let (h, fh) = (s.home(), s.root.join("fh"));
        ok(&d.ops_init(&fh, &[]));
        ok(&d.codex(&h, &fh, &[]));

        let edit_home = h.clone();
        d.once_journalled(move || append_group(&edit_home, "SessionStart", "echo mine"));
        let o = d.codex(&h, &fh, &["--hooks"]);
        assert!(!o.status.success(), "{}", text(&o));
        assert_eq!(
            read_json(&h.join("hooks.json")),
            json!({ "hooks": { "SessionStart": [group("echo mine")] } })
        );
        let (_, row) = target_rows(&d, &h).remove(0);
        assert_eq!(
            (&row["status"], &row["abandoned"]),
            (&json!("done"), &json!(true))
        );

        ok(&d.codex(&h, &fh, &["--hooks"]));
        assert_eq!(
            read_json(&h.join("hooks.json"))["hooks"]["SessionStart"],
            json!([group("echo mine"), group(&m())])
        );
    }

    #[test]
    fn a_hooks_json_edit_during_uninstall_removes_nothing() {
        let d = TestDaemon::start();
        let s = Scratch::new();
        let (h, fh) = (s.home(), s.root.join("fh"));
        ok(&d.ops_init(&fh, &[]));
        ok(&d.codex(&h, &fh, &["--hooks"]));

        let edit_home = h.clone();
        d.once_journalled(move || append_group(&edit_home, "Stop", "echo mine"));
        let o = d.codex(&h, &fh, &["--uninstall"]);
        assert!(!o.status.success(), "{}", text(&o));
        let doc = read_json(&h.join("hooks.json"));
        assert_eq!(doc["hooks"]["SessionStart"], json!([group(&m())]));
        assert_eq!(doc["hooks"]["Stop"], json!([group("echo mine")]));
        assert!(h.join(MANIFEST).exists() && h.join(STATE).exists());

        ok(&d.codex(&h, &fh, &["--uninstall"]));
        assert_eq!(
            read_json(&h.join("hooks.json"))["hooks"]["Stop"],
            json!([group("echo mine")])
        );
        assert!(!h.join(MANIFEST).exists() && !h.join(STATE).exists());
    }
}
