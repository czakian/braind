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
