//! `codex-matched execute` (contract parts 2-4): read-only validation, the claim,
//! the frozen per-task loop, rollout ownership, the frozen probe, and
//! results.json (schema codex-matched/results@2) written exactly once.
//! Codex launch mirrors run_arm.py:4930; usage parsing 4215; layer allow-list
//! mirrors snapshot_codex_home 4142 and verify_pinned_sandbox_settings 4021.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::fingerprint::{aggregate, diff_names, fingerprint_tree, sha256_file, sha256_hex};
use crate::hookstage;
use crate::pin::{self, Pin};
use crate::prepare::{copy_dereferenced, resolve_path, Env};
use crate::probe;
use crate::rollout;
use crate::tasks::{self, Task, TASKS};

pub struct Args {
    pub scratch: PathBuf,
    pub codex_bin: PathBuf,
    pub braind_bin: Option<PathBuf>,
    pub pin: Option<PathBuf>,
    pub task_timeout: u64,
    pub hook_stage: bool,
    pub stop_hook: bool,
    pub bypass_hook_trust: bool,
}

struct Prepared {
    arm: String,
    model: String,
    effort: String,
    pin_sha256: String,
    plugins_aggregate: String,
    home_skills_aggregate: String,
}

struct Braind {
    bin: PathBuf,
    sha256: String,
    pointer: String,
    command: Option<String>,
    stop_command: Option<String>,
}

struct Plan {
    scratch: PathBuf,
    codex_home: PathBuf,
    matched: PathBuf,
    codex_bin: PathBuf,
    prepared: Prepared,
    agents: String,
    settings: (String, String),
    braind: Braind,
    layer: Layer,
}

pub struct Layer {
    files: BTreeMap<String, String>,
    aggregate: String,
}

// ------------------------------------------------------------ validation

fn refuse(msg: impl std::fmt::Display) -> String {
    format!("refusing: {msg}")
}

fn read_prepared(scratch: &Path) -> Result<Prepared, String> {
    let path = scratch.join("prepared.json");
    let bytes = fs::read(&path).map_err(|e| {
        refuse(format!(
            "{} is unreadable ({e}); run `codex-matched prepare` into a fresh scratch first",
            path.display()
        ))
    })?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|e| refuse(format!("prepared.json: {e}")))?;
    if v["schema"] != "codex-matched/prepared@1" {
        return Err(refuse("prepared.json has the wrong schema"));
    }
    let field = |k: &str| {
        v[k].as_str()
            .map(str::to_owned)
            .ok_or_else(|| refuse(format!("prepared.json lacks {k}")))
    };
    Ok(Prepared {
        arm: field("arm")?,
        model: field("model")?,
        effort: field("effort")?,
        pin_sha256: field("pin_sha256")?,
        plugins_aggregate: field("plugins_aggregate")?,
        home_skills_aggregate: field("home_skills_aggregate")?,
    })
}

/// config.toml in the prepared home, parsed; the launch settings must equal the pin.
fn read_config(codex_home: &Path, pin: &Pin) -> Result<toml::Table, String> {
    let path = codex_home.join("config.toml");
    let text = fs::read_to_string(&path)
        .map_err(|e| refuse(format!("{} is unreadable ({e})", path.display())))?;
    let table: toml::Table = text
        .parse()
        .map_err(|e| refuse(format!("{} does not parse ({e})", path.display())))?;
    for (key, want) in [
        ("approval_policy", &pin.approval_policy),
        ("sandbox_mode", &pin.sandbox_mode),
    ] {
        if table.get(key).and_then(|v| v.as_str()) != Some(want) {
            return Err(refuse(format!(
                "{} must set {key} = \"{want}\" (the pin); the launch settings changed since prepare",
                path.display()
            )));
        }
    }
    Ok(table)
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Layer fingerprint (pinned encoding). Allow-list: config.toml, hooks.json,
/// AGENTS.md (+ override), skills/, agents/, plugins/, the HOME-level skills
/// keyed `@home/.agents/skills/...`, and the content of every hook executable.
pub fn layer(codex_home: &Path, scratch: &Path) -> Result<Layer, String> {
    let mut files = BTreeMap::new();
    for name in [
        "config.toml",
        "hooks.json",
        "AGENTS.md",
        "AGENTS.override.md",
    ] {
        let p = codex_home.join(name);
        if exists(&p) {
            files.insert(name.to_string(), sha256_file(&p)?);
        }
    }
    let trees = [
        ("skills", codex_home.join("skills")),
        ("agents", codex_home.join("agents")),
        ("plugins", codex_home.join("plugins")),
        ("@home/.agents/skills", scratch.join("home/.agents/skills")),
    ];
    for (prefix, dir) in trees {
        if fs::metadata(&dir).is_ok_and(|m| m.is_dir()) {
            for (rel, sha) in fingerprint_tree(&dir)?.files {
                files.insert(format!("{prefix}/{rel}"), sha);
            }
        }
    }
    let marker = scratch.join(".braind/brain.toml");
    if exists(&marker) {
        files.insert("@scratch/.braind/brain.toml".into(), sha256_file(&marker)?);
    }
    // An unparsable hooks.json (a mid-arm edit) already moved its own digest above.
    for exe in hookstage::hook_executables(codex_home).unwrap_or_default() {
        let sha = sha256_file(&exe).unwrap_or_else(|_| "MISSING".into());
        files.insert(format!("hook-exe:{}", exe.display()), sha);
    }
    Ok(Layer {
        aggregate: aggregate(&files),
        files,
    })
}

/// The zone every codex child runs in; `rollout` accepts only this `<timezone>`.
pub const CHILD_TZ: &str = "Etc/UTC";

fn validate(args: &Args) -> Result<Plan, String> {
    if args.stop_hook && !args.hook_stage {
        return Err(refuse(
            "--stop-hook requires --hook-stage and --bypass-hook-trust",
        ));
    }
    if args.hook_stage && !args.bypass_hook_trust {
        return Err(refuse(
            "--hook-stage requires --bypass-hook-trust: scratch trust is never persisted, so \
             without the bypass codex would silently skip the registered hooks",
        ));
    }
    let env = Env::from_process()?;
    let matched = tasks::default_matched_dir();
    let scratch = fs::canonicalize(&args.scratch).map_err(|e| {
        refuse(format!(
            "--scratch {} cannot be resolved ({e})",
            args.scratch.display()
        ))
    })?;
    let live =
        resolve_path(&env.live_codex).map_err(|e| refuse(format!("live codex home: {e}")))?;
    if scratch.starts_with(&live) {
        return Err(refuse(format!(
            "scratch {} is the live codex home or inside it ({}); a measured arm must never run there",
            scratch.display(),
            live.display()
        )));
    }
    if exists(&scratch.join("claim.json")) {
        return Err(refuse(format!(
            "{} holds claim.json: this scratch is spent. Prepare a fresh scratch; there is no resume",
            scratch.display()
        )));
    }
    let prepared = read_prepared(&scratch)?;
    let codex_home = scratch.join("home/.codex");
    match fs::canonicalize(&codex_home) {
        Ok(c) if c.is_dir() && !c.starts_with(&live) => {}
        _ => {
            return Err(refuse(format!(
                "{} is not a usable scratch CODEX_HOME",
                codex_home.display()
            )))
        }
    }
    for p in [
        codex_home.join("AGENTS.override.md"),
        scratch.join("home/AGENTS.override.md"),
    ] {
        if exists(&p) {
            return Err(refuse(format!(
                "{} exists; an override would replace the pinned AGENTS.md",
                p.display()
            )));
        }
    }
    tasks::verify_frozen(&matched)?;

    let pin_path = args
        .pin
        .clone()
        .unwrap_or_else(|| matched.join("pinned-before-inputs.json"));
    let pin = pin::load(&pin_path)?;
    if pin.sha256 != prepared.pin_sha256 {
        return Err(refuse(format!(
            "the pin {} changed since prepare (prepared {}, now {})",
            pin_path.display(),
            prepared.pin_sha256,
            pin.sha256
        )));
    }
    let agents_bytes =
        fs::read(codex_home.join("AGENTS.md")).map_err(|e| refuse(format!("AGENTS.md: {e}")))?;
    if sha256_hex(&agents_bytes) != pin.agents_sha256 {
        return Err(refuse("AGENTS.md no longer matches the pin"));
    }
    verify_pinned_layers(&codex_home, &scratch, &pin, &prepared)?;
    let config = read_config(&codex_home, &pin)?;

    let bin_arg = match &args.braind_bin {
        Some(b) => b.clone(),
        None => env.braind_bin.clone(),
    };
    let bin = fs::canonicalize(&bin_arg).map_err(|e| {
        refuse(format!(
            "braind binary {} cannot be resolved ({e})",
            bin_arg.display()
        ))
    })?;
    let discovery = hookstage::discover(
        &codex_home,
        &config,
        &bin,
        args.hook_stage,
        args.stop_hook,
        args.bypass_hook_trust,
    )?;
    let pointer = hookstage::pointer(&bin, &scratch.join("home"), &codex_home)?;
    let braind = Braind {
        sha256: sha256_file(&bin)?,
        bin,
        pointer,
        command: discovery.braind_command,
        stop_command: discovery.stop_command,
    };
    let codex_bin = hookstage::resolve_executable(&args.codex_bin)
        .map_err(|why| refuse(format!("codex binary {why}")))?;
    let layer = layer(&codex_home, &scratch)?;
    Ok(Plan {
        settings: (pin.approval_policy.clone(), pin.sandbox_mode.clone()),
        agents: String::from_utf8_lossy(&agents_bytes).into_owned(),
        scratch,
        codex_home,
        matched,
        codex_bin,
        prepared,
        braind,
        layer,
    })
}

/// Pinned skill files intact (a stage layer may ADD skills), frozen plugins and
/// the empty HOME-level skills root still equal prepared.json.
fn verify_pinned_layers(
    codex_home: &Path,
    scratch: &Path,
    pin: &Pin,
    prepared: &Prepared,
) -> Result<(), String> {
    let skills = fingerprint_tree(&codex_home.join("skills"))?.files;
    let altered: BTreeMap<_, _> = pin
        .skills_files
        .iter()
        .filter(|(k, v)| skills.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !altered.is_empty() {
        let present = skills
            .into_iter()
            .filter(|(k, _)| altered.contains_key(k))
            .collect();
        return Err(refuse(format!(
            "pinned skill files changed or missing since prepare: {}",
            diff_names(&altered, &present)
        )));
    }
    for (what, dir, want) in [
        (
            "plugins",
            codex_home.join("plugins"),
            &prepared.plugins_aggregate,
        ),
        (
            "HOME-level skills",
            scratch.join("home/.agents/skills"),
            &prepared.home_skills_aggregate,
        ),
    ] {
        let got = fingerprint_tree(&dir)
            .map_err(|e| refuse(format!("{what} {}: {e}", dir.display())))?
            .aggregate;
        if &got != want {
            return Err(refuse(format!(
                "the frozen {what} tree no longer equals prepared.json"
            )));
        }
    }
    Ok(())
}

// ------------------------------------------------------------ the claim

/// The FIRST mutation, and never undone: create_new makes a second execute
/// (concurrent or after a crash) refuse instead of re-running a spent scratch.
fn claim(scratch: &Path, started_at: &str) -> Result<(), String> {
    let path = scratch.join("claim.json");
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                refuse("another execute already claimed this scratch; prepare a fresh one")
            }
            _ => format!("cannot create {}: {e}", path.display()),
        })?;
    let body = json!({
        "pid": std::process::id(),
        "started_at": started_at,
        "argv": std::env::args().collect::<Vec<_>>(),
    });
    f.write_all(body.to_string().as_bytes())
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------ child processes

/// Run to completion or kill the whole process group at `timeout`.
/// Returns (exit code, or -signal; -9 on timeout).
fn run_child(cmd: &mut Command, timeout: Duration) -> Result<i32, String> {
    let mut child = cmd
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot launch {:?}: {e}", cmd.get_program()))?;
    let start = Instant::now();
    let code = |s: ExitStatus| s.code().unwrap_or_else(|| -s.signal().unwrap_or(1));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(code(status));
        }
        if start.elapsed() >= timeout {
            // SAFETY: signalling the child's own process group.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            return Ok(-9);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn parse_events(text: &str) -> (Option<String>, BTreeMap<&'static str, u64>, bool) {
    const KEYS: [&str; 4] = [
        "input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "reasoning_output_tokens",
    ];
    let mut thread = None;
    let mut last_agent_msg: Option<String> = None;
    let mut usage: BTreeMap<&'static str, u64> = KEYS.iter().map(|k| (*k, 0)).collect();
    for ev in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
    {
        if ev["type"] == "thread.started" {
            if let Some(t) = ev["thread_id"].as_str().filter(|t| !t.is_empty()) {
                thread = Some(t.to_string());
            }
        }
        if ev["type"] == "item.completed" && ev["item"]["type"] == "agent_message" {
            last_agent_msg = ev["item"]["text"].as_str().map(str::to_owned);
        }
        for k in KEYS {
            *usage.get_mut(k).expect("seeded") += ev["usage"][k].as_u64().unwrap_or(0);
        }
    }
    let nonempty = last_agent_msg
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    (thread, usage, nonempty)
}

fn ledger_lines(scratch: &Path) -> Result<usize, String> {
    let path = scratch.join("braind-home/hooks/counters.jsonl");
    match fs::read_to_string(&path) {
        Ok(t) => Ok(t.lines().filter(|l| !l.trim().is_empty()).count()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

// ------------------------------------------------------------ the arm

struct Row {
    task: &'static Task,
    meta: Value,
    thread_id: Option<String>,
    rollout: Option<PathBuf>,
    codex_exit: i32,
    seconds: f64,
    check_pass: Option<bool>,
    check_tail: String,
    usage: BTreeMap<&'static str, u64>,
    delivery: &'static str,
    stop_blocks: usize,
    last_agent_message_nonempty: bool,
}

fn run_task(plan: &Plan, args: &Args, task: &'static Task) -> Result<Row, String> {
    let dir = plan.matched.join("tasks").join(task.dir_name());
    let meta: Value =
        serde_json::from_slice(&fs::read(dir.join("task.json")).map_err(|e| e.to_string())?)
            .map_err(|e| format!("{}: {e}", dir.join("task.json").display()))?;
    let prompt = fs::read_to_string(dir.join("prompt.txt")).map_err(|e| e.to_string())?;
    let repo = plan.scratch.join("repos").join(task.dir_name());
    let run_dir = plan.scratch.join("runs").join(task.id);
    fs::create_dir_all(&run_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(repo.parent().expect("repos dir")).map_err(|e| e.to_string())?;
    copy_dereferenced(&dir.join("fixture"), &repo)?;
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status();
    if !git.is_ok_and(|s| s.success()) {
        return Err(format!("git init failed in {}", repo.display()));
    }

    let (events, stderr) = (run_dir.join("events.jsonl"), run_dir.join("stderr.txt"));
    let mut cmd = Command::new(&plan.codex_bin);
    cmd.args(["exec", "--json", "--skip-git-repo-check", "-C"])
        .arg(&repo)
        .args(["-m", &plan.prepared.model, "-c"])
        .arg(format!(
            "model_reasoning_effort=\"{}\"",
            plan.prepared.effort
        ));
    if args.bypass_hook_trust {
        cmd.arg("--dangerously-bypass-hook-trust");
    }
    if args.stop_hook {
        cmd.env("BRAIND_HOME", plan.scratch.join("braind-home"));
    }
    cmd.arg(&prompt)
        .env("HOME", plan.scratch.join("home"))
        .env("CODEX_HOME", &plan.codex_home)
        .env("TZ", CHILD_TZ)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&events).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&stderr).map_err(|e| e.to_string())?);
    let t0 = Instant::now();
    let codex_exit = run_child(&mut cmd, Duration::from_secs(args.task_timeout))?;
    let seconds = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    let (thread_id, usage, last_agent_message_nonempty) = parse_events(&String::from_utf8_lossy(
        &fs::read(&events).map_err(|e| e.to_string())?,
    ));

    let (check_pass, check_tail) = run_check(plan, &dir, &repo, &run_dir);
    let rollout = rollout::resolve(
        &plan.codex_home,
        thread_id.as_deref(),
        &repo,
        &prompt,
        &plan.agents,
    )
    .ok();
    // The count needs only a readable single rollout; ownership is separate.
    let counted = rollout::unique_plain(&plan.codex_home, thread_id.as_deref()).ok();
    let n = counted
        .as_deref()
        .map_or(0, |p| hookstage::delivery_count(p, &plan.braind.pointer));
    let stop_blocks = counted.as_deref().map_or(0, hookstage::stop_block_count);
    Ok(Row {
        task,
        meta,
        thread_id,
        rollout,
        codex_exit,
        seconds,
        check_pass,
        check_tail,
        usage,
        delivery: hookstage::delivery_status(args.hook_stage, n),
        stop_blocks,
        last_agent_message_nonempty,
    })
}

/// `python3 -E -B check.py <repo>` under the scratch HOME, parent PYTHON* ignored:
/// exit 0 = pass, 1 = fail, anything else (or no python) = unknown.
fn run_check(plan: &Plan, task_dir: &Path, repo: &Path, run_dir: &Path) -> (Option<bool>, String) {
    let out = run_dir.join("check.txt");
    let Ok(f) = fs::File::create(&out) else {
        return (None, "cannot create check.txt".into());
    };
    let mut cmd = Command::new("python3");
    cmd.args(["-E", "-B"])
        .arg(task_dir.join("check.py"))
        .arg(repo)
        .env("HOME", plan.scratch.join("home"))
        .env("CODEX_HOME", &plan.codex_home)
        .env("PYTHONOPTIMIZE", "0")
        .stdin(Stdio::null())
        .stdout(f.try_clone().expect("dup check.txt"))
        .stderr(f);
    let code = run_child(&mut cmd, Duration::from_secs(120)).unwrap_or(-1);
    let text = fs::read_to_string(&out).unwrap_or_default();
    let tail: Vec<char> = text.trim().chars().collect();
    let tail: String = tail[tail.len().saturating_sub(300)..].iter().collect();
    match code {
        0 => (Some(true), tail),
        1 => (Some(false), tail),
        _ => (None, tail),
    }
}

/// Returns true when the arm is valid (`arm_status == ok`).
pub fn run(args: &Args) -> Result<bool, String> {
    let mut plan = validate(args)?;
    let started = chrono::Utc::now();
    claim(&plan.scratch, &started.to_rfc3339())?;
    if args.stop_hook {
        let marker_dir = plan.scratch.join(".braind");
        fs::create_dir_all(&marker_dir).map_err(|e| format!("create marker dir: {e}"))?;
        fs::write(
            marker_dir.join("brain.toml"),
            "brain = \"codex-matched-scratch\"\n",
        )
        .map_err(|e| format!("write scratch marker: {e}"))?;
        fs::create_dir_all(plan.scratch.join("braind-home"))
            .map_err(|e| format!("create scratch BRAIND_HOME: {e}"))?;
        plan.layer = layer(&plan.codex_home, &plan.scratch)?;
    }
    let version = Command::new(&plan.codex_bin)
        .arg("--version")
        .env("HOME", plan.scratch.join("home"))
        .env("CODEX_HOME", &plan.codex_home)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(
            || "unavailable".to_string(),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        );

    let mut rows = Vec::new();
    let mut drift = false;
    for task in &TASKS {
        rows.push(run_task(&plan, args, task)?);
        if layer(&plan.codex_home, &plan.scratch)?.aggregate != plan.layer.aggregate {
            drift = true;
            break;
        }
    }

    // Ownership is per task; a thread or rollout may certify only one task.
    let (mut threads, mut files) = (HashSet::new(), HashSet::new());
    for r in &mut rows {
        let fresh = r
            .thread_id
            .as_ref()
            .is_none_or(|t| threads.insert(t.clone()))
            & r.rollout.as_ref().is_none_or(|p| files.insert(p.clone()));
        if !fresh {
            r.rollout = None;
        }
    }
    let mapped: Vec<PathBuf> = rows.iter().filter_map(|r| r.rollout.clone()).collect();
    let end = (chrono::Utc::now() + chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let probed = probe::run(
        &plan.scratch,
        &mapped,
        &plan.matched.join("../probe.py"),
        &started.format("%Y-%m-%d").to_string(),
        &end,
    )?;

    let mut insufficient = BTreeMap::new();
    let mut task_rows = Vec::new();
    for r in &rows {
        let probe_row = r
            .thread_id
            .as_ref()
            .filter(|_| r.rollout.is_some())
            .and_then(|t| probed.rows.get(t));
        let reason = match (&r.rollout, r.check_pass, probe_row) {
            (None, ..) => Some("unmapped"),
            (_, None, _) => Some("check-unknown"),
            (_, _, None) => Some("unverified"),
            (_, _, Some(p)) if p.subagent => Some("subagent"),
            (_, _, Some(p)) if !p.eligible => Some("ineligible"),
            _ => None,
        };
        if let Some(why) = reason {
            insufficient.insert(r.task.id.to_string(), why);
        }
        task_rows.push(json!({
            "id": r.task.id, "slug": r.task.slug,
            "stratum": r.meta["stratum"], "family": r.meta["family"],
            "thread_id": r.thread_id, "rollout": r.rollout,
            "codex_exit": r.codex_exit, "seconds": r.seconds,
            "check_pass": r.check_pass, "check_tail": r.check_tail,
            "usage": r.usage,
            "probe_eligible": probe_row.map(|p| p.eligible),
            "hook_delivery": r.delivery,
            "stop_blocks": r.stop_blocks,
            "last_agent_message_nonempty": r.last_agent_message_nonempty,
        }));
    }
    for t in TASKS.iter().skip(rows.len()) {
        insufficient.insert(t.id.to_string(), "not-run");
    }
    let sample = if insufficient.is_empty() {
        "complete"
    } else {
        "insufficient-sample"
    };
    let stop_ledger_lines = if args.stop_hook {
        ledger_lines(&plan.scratch)?
    } else {
        0
    };
    let arm_status = if drift {
        "invalid-layer-drift"
    } else if let Some(s) = rows.iter().find_map(|r| {
        hookstage::arm_status_for(r.delivery)
            .or_else(|| (r.stop_blocks > 0).then_some("invalid-unexpected-stop"))
    }) {
        s
    } else if stop_ledger_lines > 0 {
        "invalid-unexpected-stop"
    } else {
        "ok"
    };

    let results = json!({
        "schema": "codex-matched/results@2",
        "arm": plan.prepared.arm, "model": plan.prepared.model, "effort": plan.prepared.effort,
        "codex_version": version,
        "pin_sha256": plan.prepared.pin_sha256,
        "layer": {
            "aggregate_sha256": plan.layer.aggregate,
            "file_count": plan.layer.files.len(),
            "files": plan.layer.files,
        },
        "braind": {
            "bin": plan.braind.bin,
            "sha256": plan.braind.sha256,
            "pointer_sha256": sha256_hex(plan.braind.pointer.as_bytes()),
        },
        "hook_stage": plan.braind.command.as_ref().map(|c| json!({
            "braind_command": c,
            "stop_command": plan.braind.stop_command,
        })),
        "stop_ledger_lines": stop_ledger_lines,
        "bypass_hook_trust": args.bypass_hook_trust,
        "launch_settings": {
            "approval_policy": plan.settings.0, "sandbox_mode": plan.settings.1,
            "task_timeout_secs": args.task_timeout,
        },
        "arm_status": arm_status,
        "sample_status": sample,
        "insufficient_sample_tasks": insufficient,
        "probe_command": probed.command,
        "tasks": task_rows,
    });
    write_once(&plan.scratch, &results)?;
    println!("arm_status={arm_status} sample_status={sample}");
    Ok(arm_status == "ok")
}

/// results.json is written exactly once: temp file, then a hard link that fails
/// if the name is taken, so a second writer can never replace it.
fn write_once(scratch: &Path, results: &Value) -> Result<(), String> {
    let tmp = scratch.join("results.json.tmp");
    fs::write(
        &tmp,
        serde_json::to_vec_pretty(results).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("write results: {e}"))?;
    let linked = fs::hard_link(&tmp, scratch.join("results.json"));
    let _ = fs::remove_file(&tmp);
    linked.map_err(|e| format!("results.json was not written once: {e}"))
}
