//! `codex-matched prepare` (plan/braind-hooks item 50). Black-box tests of the
//! binary: HOME is always a tempdir, the live harness config is never touched,
//! and no model is ever launched.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_codex-matched");

/// Frozen prompt digests, pinned independently of the runner's own table so a
/// change to either side is caught.
const PROMPTS: [(&str, &str); 10] = [
    (
        "T01-range-sum",
        "1b067cdca9806be29719e85a9bc55f9e5b98ceaa9c7ff628651b90787a2ff4c8",
    ),
    (
        "T02-slugify",
        "576d59acf0881320e67f3b5346b89189b8ea7eb0f66ae8b96d691cac48269832",
    ),
    (
        "T03-config-merge",
        "02a35bf43149189cc6461bfd6a32d07272d6b009801935272205c34fb007de6f",
    ),
    (
        "T04-csv-sum",
        "646eea4c2399ec766994f3149f42aa7763c89dc2980d8827b00f4e26270c9d22",
    ),
    (
        "T05-flatten",
        "3ad93d92ebbb4a34d8e744a4f7799a3e96a13125a020e04a25538963e487c1ba",
    ),
    (
        "T06-top-words",
        "090ed1841de3a262eabc2efecb391e89c8b58db8ec2205a34486f21b989ffbd9",
    ),
    (
        "T07-days-between",
        "50d68e59b9a3fff343e2a8f661d890de4dddb2553e39322ec800a5523a9fab18",
    ),
    (
        "T08-lru-cache",
        "f96f0049e02a0b8c87c424df3820d9f91bf59d2257e55d04698b1196e515428e",
    ),
    (
        "T09-email-validator",
        "bfa008c9e59e643ac9e85203a26e0917265238298e33148e089018d385785097",
    ),
    (
        "T10-roman-numerals",
        "823b44248a3e85ff52cc5272e571175e3e6370502a5589843583aca7d0b84869",
    ),
];

/// run_arm.py `fingerprint_tree` of {a.txt: "alpha\n", sub/b.txt: "beta\n",
/// gone -> missing-target (dangling)}, computed with the Python original.
const GOLDEN_AGGREGATE: &str = "5870f10440fc0ffa9407250fe7cb98ab1dccb2abaf9adabf023abfa1949b75bf";
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn matched_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/firing-baseline/codex-matched")
}

fn copy_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for e in fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &to);
        } else {
            fs::copy(e.path(), &to).unwrap();
        }
    }
}

/// Every path under `root` (no symlink following), directories included.
fn all_paths(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    if fs::symlink_metadata(root).unwrap().is_dir() {
        for e in fs::read_dir(root).unwrap() {
            out.extend(all_paths(&e.unwrap().path()));
        }
    }
    out
}

/// A content snapshot of paths (files and link targets), for "inputs unchanged".
fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    all_paths(root)
        .into_iter()
        .map(|p| {
            let md = fs::symlink_metadata(&p).unwrap();
            let v = if md.is_dir() {
                "dir".to_string()
            } else if md.file_type().is_symlink() {
                format!("link:{}", fs::read_link(&p).unwrap().display())
            } else {
                sha(&fs::read(&p).unwrap())
            };
            (p, v)
        })
        .collect()
}

fn is_readonly(p: &Path) -> bool {
    fs::metadata(p).unwrap().permissions().mode() & 0o222 == 0
}

/// A fake HOME with live AGENTS.md, skills/ (one dangling link), a pin that
/// matches them, and a scratch path that does not yet exist.
struct World {
    tmp: tempfile::TempDir,
    home: PathBuf,
    pin: PathBuf,
}

const AGENTS: &[u8] = b"# instructions\nbe terse\n";

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let codex = home.join(".codex");
        let skills = codex.join("skills");
        fs::create_dir_all(skills.join("alpha")).unwrap();
        fs::create_dir_all(skills.join("beta/notes")).unwrap();
        fs::write(codex.join("AGENTS.md"), AGENTS).unwrap();
        fs::write(skills.join("alpha/SKILL.md"), "alpha skill\n").unwrap();
        fs::write(skills.join("beta/notes/x.md"), "x\n").unwrap();
        symlink("no-such-target", skills.join("gone")).unwrap();
        let w = World {
            home,
            pin: tmp.path().join("pin.json"),
            tmp,
        };
        w.write_pin();
        w
    }

    fn codex(&self) -> PathBuf {
        self.home.join(".codex")
    }

    fn skills(&self) -> PathBuf {
        self.codex().join("skills")
    }

    fn scratch(&self) -> PathBuf {
        self.tmp.path().join("scratch")
    }

    /// The pin recomputed from the CURRENT live inputs (independent of the
    /// runner's code: it only uses the encoding stated in the contract).
    fn write_pin(&self) {
        let files: BTreeMap<String, String> = [
            ("alpha/SKILL.md", sha(b"alpha skill\n")),
            ("beta/notes/x.md", sha(b"x\n")),
            ("gone", "UNREADABLE:FileNotFoundError".to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let rows: Vec<String> = files.iter().map(|(k, v)| format!("{k}\0{v}")).collect();
        let pin = serde_json::json!({
            "agents_sha256": sha(AGENTS),
            "model": "gpt-test",
            "effort": "high",
            "approval_policy": "never",
            "sandbox_mode": "danger-full-access",
            "skills": {
                "file_count": files.len(),
                "aggregate_sha256": sha(rows.join("\n").as_bytes()),
                "files": files,
            },
        });
        fs::write(&self.pin, serde_json::to_vec_pretty(&pin).unwrap()).unwrap();
    }

    fn prepare(&self, extra: &[&str]) -> Output {
        let scratch = self.scratch();
        let mut args = vec![
            "prepare".to_string(),
            "--scratch".into(),
            scratch.display().to_string(),
            "--pin".into(),
            self.pin.display().to_string(),
        ];
        args.extend(extra.iter().map(|s| s.to_string()));
        self.run(&args)
    }

    fn run(&self, args: &[String]) -> Output {
        Command::new(BIN)
            .args(args)
            .env("HOME", &self.home)
            .env_remove("BRAIND_HOME")
            .current_dir(self.tmp.path())
            .output()
            .unwrap()
    }

    fn fingerprint(&self, dir: &Path) -> serde_json::Value {
        let out = self.run(&["fingerprint".into(), dir.display().to_string()]);
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn write_fragment(&self, name: &str, text: &str) -> PathBuf {
        let p = self.tmp.path().join(name);
        fs::write(&p, text).unwrap();
        p
    }
}

impl Drop for World {
    /// The runner freezes directories read-only; thaw them so the tempdir can go.
    fn drop(&mut self) {
        for p in all_paths(self.tmp.path()) {
            if let Ok(md) = fs::symlink_metadata(&p) {
                if md.is_dir() {
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o755));
                }
            }
        }
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn assert_refused(o: &Output) -> String {
    assert!(!o.status.success(), "expected a refusal, got success");
    stderr(o)
}

fn python3() -> bool {
    Command::new("python3").arg("--version").output().is_ok()
}

/// Returns `available`. A test whose tool or condition is missing fails, so it
/// is never reported as passed without having run;
/// `BRAIND_ALLOW_MISSING_TEST_TOOLS=1` accepts the gap and skips it instead.
fn require(available: bool, need: &str) -> bool {
    if !available {
        assert!(
            std::env::var_os("BRAIND_ALLOW_MISSING_TEST_TOOLS").is_some(),
            "this test needs {need}; set BRAIND_ALLOW_MISSING_TEST_TOOLS=1 to skip it"
        );
        eprintln!("SKIPPED: needs {need}");
    }
    available
}

/// The denial cases need file modes to be enforced, which they are not for root.
fn need_enforced_permissions(enforced: bool) -> bool {
    require(enforced, "enforced file permissions (not running as root)")
}

// 1. Fixture invariants ----------------------------------------------------

#[test]
fn frozen_tasks_have_pinned_prompts_fixtures_and_failing_checks() {
    let tasks = matched_dir().join("tasks");
    let have_python = require(python3(), "python3 (to run each check.py)");
    for (dir, want) in PROMPTS {
        let td = tasks.join(dir);
        let prompt = fs::read(td.join("prompt.txt")).unwrap();
        assert!(prompt.len() > 40, "{dir}: prompt too short");
        assert_eq!(sha(&prompt), want, "{dir}: prompt changed");
        assert!(
            fs::read_dir(td.join("fixture")).unwrap().next().is_some(),
            "{dir}: empty fixture"
        );
        assert!(td.join("check.py").is_file(), "{dir}: no check.py");
        if have_python {
            let scratch = tempfile::tempdir().unwrap();
            let work = scratch.path().join("repo");
            copy_tree(&td.join("fixture"), &work);
            let out = Command::new("python3")
                .args(["-E", "-B"])
                .arg(td.join("check.py"))
                .arg(&work)
                .current_dir(scratch.path())
                .output()
                .unwrap();
            assert!(
                !out.status.success(),
                "{dir}: check.py passes on the pristine fixture"
            );
        }
    }
}

// 2. Fingerprint golden ----------------------------------------------------

#[test]
fn fingerprint_reproduces_the_python_aggregate_with_a_dangling_symlink() {
    let w = World::new();
    let t = w.tmp.path().join("golden");
    fs::create_dir_all(t.join("sub")).unwrap();
    fs::write(t.join("a.txt"), "alpha\n").unwrap();
    fs::write(t.join("sub/b.txt"), "beta\n").unwrap();
    symlink("missing-target", t.join("gone")).unwrap();
    let fp = w.fingerprint(&t);
    assert_eq!(fp["aggregate_sha256"], GOLDEN_AGGREGATE);
    assert_eq!(fp["file_count"], 3);
    assert_eq!(fp["files"]["gone"], "UNREADABLE:FileNotFoundError");
    // Following links: a symlinked directory is walked, not skipped.
    let linked = w.tmp.path().join("linked");
    fs::create_dir_all(&linked).unwrap();
    symlink(t.join("sub"), linked.join("sub")).unwrap();
    assert_eq!(w.fingerprint(&linked)["files"]["sub/b.txt"], sha(b"beta\n"));
}

#[test]
fn fingerprint_aborts_on_a_permission_denied_file() {
    let w = World::new();
    let t = w.tmp.path().join("denied");
    fs::create_dir_all(&t).unwrap();
    fs::write(t.join("ok.txt"), "ok\n").unwrap();
    fs::write(t.join("secret.txt"), "no\n").unwrap();
    fs::set_permissions(t.join("secret.txt"), fs::Permissions::from_mode(0o000)).unwrap();
    if !need_enforced_permissions(fs::read(t.join("secret.txt")).is_err()) {
        return;
    }
    let out = w.run(&["fingerprint".into(), t.display().to_string()]);
    let err = assert_refused(&out);
    assert!(err.contains("secret.txt"), "{err}");
    assert!(out.stdout.is_empty(), "no partial fingerprint on stdout");
}

// 3. Pin mismatch ----------------------------------------------------------

#[test]
fn agents_mismatch_refuses_lists_the_path_and_leaves_the_scratch_absent() {
    let w = World::new();
    let other = w.write_fragment("other-agents.md", "# different\n");
    let err = assert_refused(&w.prepare(&["--agents-file", other.to_str().unwrap()]));
    assert!(err.contains("AGENTS.md"), "{err}");
    assert!(err.contains(other.to_str().unwrap()), "{err}");
    assert!(err.contains(&sha(AGENTS)), "pinned digest named: {err}");
    assert!(
        fs::symlink_metadata(w.scratch()).is_err(),
        "scratch must be absent"
    );
}

#[test]
fn skills_mismatch_refuses_lists_the_paths_and_leaves_the_scratch_absent() {
    let w = World::new();
    fs::write(w.skills().join("alpha/SKILL.md"), "tampered\n").unwrap();
    fs::write(w.skills().join("new.md"), "extra\n").unwrap();
    fs::remove_file(w.skills().join("beta/notes/x.md")).unwrap();
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains("changed: alpha/SKILL.md"), "{err}");
    assert!(err.contains("missing: beta/notes/x.md"), "{err}");
    assert!(err.contains("extra: new.md"), "{err}");
    assert!(
        fs::symlink_metadata(w.scratch()).is_err(),
        "scratch must be absent"
    );
}

// 4. Scratch guard ---------------------------------------------------------

#[test]
fn an_existing_scratch_refuses_and_nothing_is_written() {
    let w = World::new();
    fs::create_dir_all(w.scratch()).unwrap();
    fs::write(w.scratch().join("keep"), "mine").unwrap();
    let before = snapshot(&w.scratch());
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains("exists"), "{err}");
    assert_eq!(snapshot(&w.scratch()), before);
}

#[test]
fn a_scratch_inside_the_live_codex_home_refuses_with_nothing_written() {
    let w = World::new();
    let before = snapshot(&w.codex());
    let inside = w.codex().join("arm");
    let o = w.run(&[
        "prepare".into(),
        "--scratch".into(),
        inside.display().to_string(),
        "--pin".into(),
        w.pin.display().to_string(),
    ]);
    let err = assert_refused(&o);
    assert!(err.contains("live"), "{err}");
    assert_eq!(snapshot(&w.codex()), before, "live home must be untouched");

    // A parent that is a symlink into the live home does not launder the path.
    let via = w.tmp.path().join("via");
    symlink(w.codex(), &via).unwrap();
    let o = w.run(&[
        "prepare".into(),
        "--scratch".into(),
        via.join("arm2").display().to_string(),
        "--pin".into(),
        w.pin.display().to_string(),
    ]);
    assert_refused(&o);
    assert_eq!(snapshot(&w.codex()), before);
}

// 5. Happy path ------------------------------------------------------------

fn seed_live_plugins(w: &World) {
    let p = w.codex().join("plugins");
    fs::create_dir_all(p.join("cache/vendor/plug")).unwrap();
    fs::write(p.join("cache/vendor/plug/SKILL.md"), "plugin skill\n").unwrap();
    symlink("nowhere", p.join("cache/dangling")).unwrap();
}

#[test]
fn prepare_lays_out_a_verified_frozen_scratch() {
    let w = World::new();
    seed_live_plugins(&w);
    fs::write(w.codex().join("auth.json"), "{\"token\":\"t\"}").unwrap();
    let frag_text = "[profiles.extra]\nmodel = \"x\"\n";
    let frag = w.write_fragment("frag.toml", frag_text);
    let live_plugins_before = snapshot(&w.codex().join("plugins"));
    let live_skills_before = snapshot(&w.skills());

    let o = w.prepare(&["--extra-config", frag.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));

    let s = w.scratch();
    let codex = s.join("home/.codex");
    let cfg_text = fs::read_to_string(codex.join("config.toml")).unwrap();
    let cfg: toml::Table = cfg_text.parse().unwrap();
    assert_eq!(cfg["model"].as_str(), Some("gpt-test"));
    assert_eq!(cfg["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(cfg["approval_policy"].as_str(), Some("never"));
    assert_eq!(cfg["sandbox_mode"].as_str(), Some("danger-full-access"));
    let brains = &cfg["mcp_servers"]["brains"];
    assert!(brains["command"]
        .as_str()
        .unwrap()
        .ends_with("/.local/bin/braind"));
    assert_eq!(brains["args"][0].as_str(), Some("connect"));
    assert_eq!(
        brains["env"]["BRAIND_HOME"].as_str(),
        Some(w.home.join(".braind").to_str().unwrap())
    );
    assert!(
        cfg_text.ends_with(frag_text),
        "fragment appended verbatim:\n{cfg_text}"
    );
    assert!(cfg.contains_key("profiles"), "fragment is parsed config");

    assert_eq!(fs::read(codex.join("AGENTS.md")).unwrap(), AGENTS);
    assert_eq!(
        fs::read(codex.join("auth.json")).unwrap(),
        b"{\"token\":\"t\"}"
    );
    let pin: serde_json::Value = serde_json::from_slice(&fs::read(&w.pin).unwrap()).unwrap();
    let skills_fp = w.fingerprint(&codex.join("skills"));
    assert_eq!(
        skills_fp["aggregate_sha256"],
        pin["skills"]["aggregate_sha256"]
    );

    // Plugin freeze: same bytes as live (dangling link kept), every dir read-only.
    let plugins = codex.join("plugins");
    let live_fp = w.fingerprint(&w.codex().join("plugins"));
    assert_eq!(w.fingerprint(&plugins), live_fp);
    for p in all_paths(&plugins) {
        if fs::symlink_metadata(&p).unwrap().is_dir() {
            assert!(is_readonly(&p), "{} must be read-only", p.display());
        }
    }
    let home_skills = s.join("home/.agents/skills");
    assert!(home_skills.is_dir() && is_readonly(&home_skills));
    assert_eq!(fs::read_dir(&home_skills).unwrap().count(), 0);

    let prepared: serde_json::Value =
        serde_json::from_slice(&fs::read(s.join("prepared.json")).unwrap()).unwrap();
    assert_eq!(prepared["schema"], "codex-matched/prepared@1");
    assert_eq!(prepared["arm"], "before");
    assert_eq!(prepared["pin_sha256"], sha(&fs::read(&w.pin).unwrap()));
    assert_eq!(prepared["model"], "gpt-test");
    assert_eq!(prepared["effort"], "high");
    assert_eq!(prepared["plugins_aggregate"], live_fp["aggregate_sha256"]);
    assert_eq!(prepared["home_skills_aggregate"], EMPTY_SHA256);
    assert_eq!(
        prepared["extra_config_sha256"][0],
        sha(frag_text.as_bytes())
    );
    assert_eq!(prepared["inputs_fingerprint"].as_str().unwrap().len(), 64);

    // Live inputs are read-only to prepare.
    assert_eq!(snapshot(&w.codex().join("plugins")), live_plugins_before);
    assert_eq!(snapshot(&w.skills()), live_skills_before);
}

#[test]
fn an_absent_live_plugin_tree_freezes_as_an_empty_read_only_directory() {
    let w = World::new();
    let o = w.prepare(&["--arm", "after"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let plugins = w.scratch().join("home/.codex/plugins");
    assert!(plugins.is_dir() && is_readonly(&plugins));
    assert_eq!(fs::read_dir(&plugins).unwrap().count(), 0);
    let prepared: serde_json::Value =
        serde_json::from_slice(&fs::read(w.scratch().join("prepared.json")).unwrap()).unwrap();
    assert_eq!(prepared["plugins_aggregate"], EMPTY_SHA256);
    assert_eq!(prepared["arm"], "after");
    assert_eq!(prepared["extra_config_sha256"], serde_json::json!([]));
}

// 6. Write-free refusal (A9.5) ---------------------------------------------

#[test]
fn an_unsafe_or_unparsable_extra_config_refuses_with_the_scratch_absent() {
    let w = World::new();
    seed_live_plugins(&w);
    let inputs = [w.codex().clone(), w.pin.clone()];
    for (name, text, needle) in [
        (
            "sandbox.toml",
            "sandbox_mode = \"workspace-write\"\n",
            "sandbox_mode",
        ),
        (
            "approval.toml",
            "approval_policy = \"on-request\"\n",
            "approval_policy",
        ),
        ("broken.toml", "this is = = not toml\n", "parse"),
    ] {
        let frag = w.write_fragment(name, text);
        let mut before: Vec<_> = inputs.iter().map(|p| snapshot(p)).collect();
        before.push(snapshot(&frag));
        let err = assert_refused(&w.prepare(&["--extra-config", frag.to_str().unwrap()]));
        assert!(err.contains(needle), "{name}: {err}");
        assert!(!w.scratch().exists(), "{name}: scratch must be absent");
        assert!(fs::symlink_metadata(w.scratch()).is_err(), "{name}");
        let mut after: Vec<_> = inputs.iter().map(|p| snapshot(p)).collect();
        after.push(snapshot(&frag));
        assert_eq!(after, before, "{name}: inputs must be unchanged");
    }
}

// 7. Phase-2 failure -------------------------------------------------------

#[test]
fn an_unreadable_plugin_file_never_yields_prepared_json() {
    let w = World::new();
    seed_live_plugins(&w);
    let secret = w.codex().join("plugins/cache/vendor/plug/SKILL.md");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    if !need_enforced_permissions(fs::read(&secret).is_err()) {
        return;
    }
    let o = w.prepare(&[]);
    let err = assert_refused(&o);
    assert!(err.contains("SKILL.md"), "{err}");
    assert!(!w.scratch().join("prepared.json").exists());
}

// 8. Plugin metadata errors (item 69) -----------------------------------------

/// Flags supplying AGENTS.md and skills from outside the live home, so only
/// the live plugin path decides the outcome. Build them BEFORE breaking the
/// live home.
fn external_inputs(w: &World) -> Vec<String> {
    let agents = w.tmp.path().join("ext-AGENTS.md");
    fs::write(&agents, AGENTS).unwrap();
    let skills = w.tmp.path().join("ext-skills");
    // The same tree World::new() lays down (copy_tree cannot copy a dangling link).
    fs::create_dir_all(skills.join("alpha")).unwrap();
    fs::create_dir_all(skills.join("beta/notes")).unwrap();
    fs::write(skills.join("alpha/SKILL.md"), "alpha skill\n").unwrap();
    fs::write(skills.join("beta/notes/x.md"), "x\n").unwrap();
    symlink("no-such-target", skills.join("gone")).unwrap();
    vec![
        "--agents-file".into(),
        agents.display().to_string(),
        "--skills-dir".into(),
        skills.display().to_string(),
    ]
}

fn prepare_with(w: &World, extra: &[String]) -> Output {
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    w.prepare(&extra)
}

#[test]
fn a_plugins_path_through_a_file_refuses_instead_of_an_empty_plugin_cache() {
    let w = World::new();
    let flags = external_inputs(&w);
    fs::remove_dir_all(w.codex()).unwrap();
    fs::write(w.codex(), "not a directory\n").unwrap();
    let err = assert_refused(&prepare_with(&w, &flags));
    assert!(err.contains(".codex/plugins"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn a_dangling_live_codex_home_refuses_instead_of_an_empty_plugin_cache() {
    let w = World::new();
    let flags = external_inputs(&w);
    fs::remove_dir_all(w.codex()).unwrap();
    symlink("no-such-codex-home", w.codex()).unwrap();
    let err = assert_refused(&prepare_with(&w, &flags));
    assert!(err.contains(".codex"), "{err}");
    assert!(err.contains("live codex home"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn an_unreadable_live_codex_home_refuses_instead_of_an_empty_plugin_cache() {
    let w = World::new();
    let flags = external_inputs(&w);
    fs::set_permissions(w.codex(), fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::metadata(w.codex().join("plugins"))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
    if !denied {
        fs::set_permissions(w.codex(), fs::Permissions::from_mode(0o755)).unwrap();
        need_enforced_permissions(false);
        return;
    }
    let o = prepare_with(&w, &flags);
    fs::set_permissions(w.codex(), fs::Permissions::from_mode(0o755)).unwrap();
    let err = assert_refused(&o);
    assert!(err.contains(".codex/plugins"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

// 9. Copied plugin files are frozen read-only (item 69) -----------------------

#[test]
fn an_executable_plugin_file_stays_executable_but_loses_its_write_bits() {
    let w = World::new();
    seed_live_plugins(&w);
    let hook = w.codex().join("plugins/cache/vendor/plug/hook.sh");
    fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let o = w.prepare(&[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let frozen = w
        .scratch()
        .join("home/.codex/plugins/cache/vendor/plug/hook.sh");
    let mode = fs::metadata(&frozen).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o555, "0755 source must freeze to 0555, got {mode:o}");
    assert!(Command::new(&frozen).status().unwrap().success());
}

#[test]
fn copied_plugin_files_are_read_only_not_just_their_directories() {
    let w = World::new();
    seed_live_plugins(&w);
    let o = w.prepare(&[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let plugins = w.scratch().join("home/.codex/plugins");
    let mut files = 0;
    for p in all_paths(&plugins) {
        let md = fs::symlink_metadata(&p).unwrap();
        if md.file_type().is_file() {
            files += 1;
            assert_eq!(
                md.permissions().mode() & 0o777,
                0o444,
                "{} must be 0444",
                p.display()
            );
            // Only root may open a 0444 file for writing.
            if !is_root() {
                assert!(
                    fs::OpenOptions::new().write(true).open(&p).is_err(),
                    "{} opened for write",
                    p.display()
                );
            }
        }
    }
    assert!(files > 0, "the seeded plugin file must be copied");
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
}

#[test]
fn a_plugins_regular_file_refuses_instead_of_an_empty_plugin_cache() {
    let w = World::new();
    fs::write(w.codex().join("plugins"), "not a directory\n").unwrap();
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains(".codex/plugins"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn a_dangling_plugins_symlink_refuses_instead_of_an_empty_plugin_cache() {
    let w = World::new();
    symlink("no-such-plugins", w.codex().join("plugins")).unwrap();
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains(".codex/plugins"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn a_plugins_symlink_to_a_real_directory_is_followed() {
    let w = World::new();
    let real = w.tmp.path().join("real-plugins");
    fs::create_dir_all(real.join("cache")).unwrap();
    fs::write(real.join("cache/SKILL.md"), "plugin skill\n").unwrap();
    symlink(&real, w.codex().join("plugins")).unwrap();
    let o = w.prepare(&[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let copied = w.scratch().join("home/.codex/plugins/cache/SKILL.md");
    assert_eq!(fs::read(copied).unwrap(), b"plugin skill\n");
}

// 10. Scratch containment survives `..` (item 69) -----------------------------

fn prepare_into(w: &World, scratch: &Path) -> Output {
    w.run(&[
        "prepare".into(),
        "--scratch".into(),
        scratch.display().to_string(),
        "--pin".into(),
        w.pin.display().to_string(),
    ])
}

#[test]
fn a_scratch_reaching_the_live_codex_home_through_dotdot_refuses_with_nothing_written() {
    let w = World::new();
    let before = snapshot(&w.codex());
    // `detour` does not exist, so the lexical tail still holds the `..`.
    let sneaky = w.tmp.path().join("detour/../home/.codex/arm");
    let err = assert_refused(&prepare_into(&w, &sneaky));
    assert!(err.contains("live"), "{err}");
    assert!(!w.codex().join("arm").exists(), "nothing may be written");
    assert_eq!(snapshot(&w.codex()), before, "live home must be untouched");

    // Same, with the detour existing and the `..` climbing out of live itself.
    let inside = w.tmp.path().join("home/.codex/skills/../arm2");
    let err = assert_refused(&prepare_into(&w, &inside));
    assert!(err.contains("live"), "{err}");
    assert_eq!(snapshot(&w.codex()), before);
}

#[test]
fn a_dotdot_scratch_that_stays_outside_the_live_home_still_prepares() {
    let w = World::new();
    let ok = w.tmp.path().join("fresh/../outside-scratch");
    let o = prepare_into(&w, &ok);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(w.tmp.path().join("outside-scratch/prepared.json").is_file());
    assert!(!w.codex().join("outside-scratch").exists());
}

// 11. Live auth.json errors refuse instead of silently omitting auth.json -----

#[test]
fn a_dangling_auth_json_symlink_refuses_instead_of_silently_omitting_it() {
    let w = World::new();
    symlink("no-such-auth.json", w.codex().join("auth.json")).unwrap();
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains("auth.json"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn an_unreadable_auth_json_refuses_instead_of_silently_omitting_it() {
    let w = World::new();
    let auth = w.codex().join("auth.json");
    fs::write(&auth, "{\"token\":\"secret\"}").unwrap();
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&auth).is_ok() {
        fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
        need_enforced_permissions(false);
        return;
    }
    let o = w.prepare(&[]);
    fs::set_permissions(&auth, fs::Permissions::from_mode(0o600)).unwrap();
    let err = assert_refused(&o);
    assert!(err.contains("auth.json"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

#[test]
fn a_directory_at_auth_json_refuses_instead_of_silently_omitting_it() {
    let w = World::new();
    fs::create_dir(w.codex().join("auth.json")).unwrap();
    let err = assert_refused(&w.prepare(&[]));
    assert!(err.contains("auth.json"), "{err}");
    assert!(!w.scratch().exists(), "nothing may be written");
}

// 12. System skills (.system/) are frozen read-only while skills/ stays writable

#[test]
fn prepare_freezes_system_skills_read_only_while_leaving_skills_root_writable() {
    let w = World::new();
    let sys = w.skills().join(".system");
    fs::create_dir_all(sys.join("skill-installer/scripts")).unwrap();
    let marker = sys.join(".codex-system-skills.marker");
    let skill_md = sys.join("skill-installer/SKILL.md");
    let script = sys.join("skill-installer/scripts/install.sh");
    fs::write(&marker, "0.171.0\n").unwrap();
    fs::write(&skill_md, "# system skill\n").unwrap();
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    // Update the pin to match the skills tree including .system/.
    let fp = w.fingerprint(&w.skills());
    let pin = serde_json::json!({
        "agents_sha256": sha(AGENTS),
        "model": "gpt-test",
        "effort": "high",
        "approval_policy": "never",
        "sandbox_mode": "danger-full-access",
        "skills": fp,
    });
    fs::write(&w.pin, serde_json::to_vec_pretty(&pin).unwrap()).unwrap();
    let live_skills_before = snapshot(&w.skills());

    let o = w.prepare(&[]);
    assert!(o.status.success(), "{}", stderr(&o));

    let copied_skills = w.scratch().join("home/.codex/skills");
    let copied_sys = copied_skills.join(".system");
    assert!(copied_sys.is_dir());

    // Every directory under .system/ (including .system itself) must be 0555,
    // and every regular file must have write bits (0222) cleared.
    let mut dirs = 0;
    let mut files = 0;
    for p in all_paths(&copied_sys) {
        let md = fs::symlink_metadata(&p).unwrap();
        let mode = md.permissions().mode() & 0o777;
        if md.is_dir() {
            dirs += 1;
            assert_eq!(mode, 0o555, "{} must be 0555, got {mode:o}", p.display());
        } else if md.file_type().is_file() {
            files += 1;
            assert_eq!(
                mode & 0o222,
                0,
                "{} must have write bits cleared, got {mode:o}",
                p.display()
            );
            if !is_root() {
                assert!(
                    fs::OpenOptions::new().write(true).open(&p).is_err(),
                    "{} opened for write",
                    p.display()
                );
            }
        }
    }
    assert_eq!(dirs, 3, "expected .system, skill-installer, and scripts");
    assert_eq!(files, 3, "expected marker, SKILL.md, and install.sh");

    // Executable script inside .system/ stays executable while losing write bits.
    let copied_script = copied_sys.join("skill-installer/scripts/install.sh");
    assert_eq!(
        fs::metadata(&copied_script).unwrap().permissions().mode() & 0o777,
        0o555
    );
    assert!(Command::new(&copied_script).status().unwrap().success());

    // Creating a file inside .system/ is rejected (when not root).
    if !is_root() {
        assert!(
            fs::write(copied_sys.join("new.marker"), "0.174.0\n").is_err(),
            ".system/ must reject new file writes"
        );
    }

    // skills/ itself remains writable so `braind install codex` can layer stage-1 skills.
    assert!(
        !is_readonly(&copied_skills),
        "home/.codex/skills/ must remain writable"
    );
    let installed = copied_skills.join("attach");
    fs::create_dir(&installed).expect("braind install codex must be able to create skills/attach");
    fs::write(installed.join("SKILL.md"), "# attach\n")
        .expect("braind install codex must be able to write skills/attach/SKILL.md");

    // Live source skills tree is never mutated or frozen.
    assert_eq!(snapshot(&w.skills()), live_skills_before);
    assert!(
        !is_readonly(&sys),
        "live skills/.system must remain untouched"
    );
}
