//! `braind install codex`: stage-1 skills/agent + stage-2 SessionStart +
//! stage-3 Stop hook, recorded write-ahead in `hook-ops` (`hook_ops`) via `ops.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{hooks, ops};

pub(super) const MANIFEST: &str = ".braind-codex-manifest.json";
pub(super) const LOCK: &str = ".braind-install.lock";
pub(super) const BACKUP_SUFFIX: &str = ".bak-braind";

const USAGE: &str = "\
usage: braind install codex [--hooks] [--stop-hook] [--dry-run] [--force] [--ops-brain <B>] [--unrecorded]
       braind install codex --uninstall [--stage 1|2|3] [--dry-run] [--offline] [--ops-brain <B>] [--unrecorded]
       braind install codex --revert <op> [--ops-brain <B>]
       braind install codex --abandon <op> [--ops-brain <B>]";

macro_rules! embed {
    ($($rel:literal),* $(,)?) => { [$(($rel, include_str!(concat!("../../../../clients/codex/", $rel)))),*] };
}

pub const PAYLOAD: [(&str, &str); 10] = embed![
    "skills/attach/SKILL.md",
    "skills/create-brain/SKILL.md",
    "skills/create-skill/SKILL.md",
    "skills/detach/SKILL.md",
    "skills/discover/SKILL.md",
    "skills/forget/SKILL.md",
    "skills/learn/SKILL.md",
    "skills/relearn/SKILL.md",
    "skills/scheme/SKILL.md",
    "agents/braind-agent.toml",
];

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Manifest {
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

#[derive(Default)]
pub(super) struct Opts {
    pub hooks: bool,
    pub stop_hook: bool,
    pub dry_run: bool,
    pub force: bool,
    pub uninstall: bool,
    pub stage: Option<u8>,
    pub exe: Option<PathBuf>,
    pub ops_brain: Option<String>,
    pub unrecorded: bool,
    pub offline: bool,
    pub revert: Option<String>,
    pub abandon: Option<String>,
}

fn next_val<'a>(flag: &str, it: &mut impl Iterator<Item = &'a String>) -> Result<String, String> {
    it.next()
        .cloned()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{flag} requires a value\n{USAGE}"))
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--hooks" => o.hooks = true,
            "--stop-hook" => {
                o.stop_hook = true;
                o.hooks = true;
            }
            "--dry-run" => o.dry_run = true,
            "--force" => o.force = true,
            "--uninstall" => o.uninstall = true,
            "--unrecorded" => o.unrecorded = true,
            "--offline" => o.offline = true,
            "--stage" => {
                o.stage = Some(match it.next().map(String::as_str) {
                    Some("1") => 1,
                    Some("2") => 2,
                    Some("3") => 3,
                    _ => return Err(format!("--stage takes 1, 2 or 3\n{USAGE}")),
                })
            }
            "--exe" => o.exe = Some(PathBuf::from(next_val("--exe", &mut it)?)),
            "--ops-brain" => o.ops_brain = Some(next_val("--ops-brain", &mut it)?),
            "--revert" => o.revert = Some(next_val("--revert", &mut it)?),
            "--abandon" => o.abandon = Some(next_val("--abandon", &mut it)?),
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    let reject = |bad: bool, msg: &str| {
        if bad {
            Err(format!("{msg}\n{USAGE}"))
        } else {
            Ok(())
        }
    };
    reject(
        o.uninstall && (o.hooks || o.stop_hook),
        "--uninstall does not take --hooks or --stop-hook (use --stage)",
    )?;
    reject(
        o.stage.is_some() && !o.uninstall,
        "--stage applies to --uninstall",
    )?;
    reject(
        o.uninstall && o.force,
        "--force does not apply to --uninstall",
    )?;
    reject(
        o.offline && !o.uninstall,
        "--offline applies only to --uninstall",
    )?;
    reject(
        o.offline && (o.unrecorded || o.ops_brain.is_some() || o.dry_run),
        "--offline cannot combine with --unrecorded, --ops-brain or --dry-run",
    )?;
    reject(
        o.unrecorded && o.ops_brain.is_some(),
        "--unrecorded cannot combine with --ops-brain",
    )?;
    reject(
        o.revert.is_some() && o.abandon.is_some(),
        "--revert and --abandon are mutually exclusive",
    )?;
    reject(
        (o.revert.is_some() || o.abandon.is_some())
            && (o.uninstall
                || o.hooks
                || o.stop_hook
                || o.force
                || o.stage.is_some()
                || o.offline
                || o.unrecorded
                || o.dry_run),
        "--revert/--abandon cannot combine with install/uninstall/dry-run/unrecorded flags",
    )?;
    Ok(o)
}

fn codex_home() -> Result<PathBuf, String> {
    match std::env::var_os("CODEX_HOME") {
        Some(v) if v.is_empty() => Err(
            "CODEX_HOME is set but empty; unset it (default ~/.codex) or point it at the codex home"
                .into(),
        ),
        Some(v) => Ok(PathBuf::from(v)),
        None => std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".codex"))
            .ok_or_else(|| "neither CODEX_HOME nor HOME is set".into()),
    }
}

pub async fn run(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let home = codex_home()?;
    ops::guard_live(&home, o.unrecorded, o.ops_brain.is_some())?;
    if o.dry_run || o.unrecorded {
        return run_unrecorded(&home, &o);
    }
    if o.offline {
        return ops::run_offline_uninstall(&home, &o, args).await;
    }
    if let Some(id) = o.abandon.as_deref() {
        return ops::run_abandon(&home, &o, id).await;
    }
    if let Some(id) = o.revert.as_deref() {
        return ops::run_revert(&home, &o, args, id).await;
    }
    ops::run_recorded(&home, &o, args).await
}

fn run_unrecorded(home: &Path, o: &Opts) -> Result<(), String> {
    if o.uninstall && !home.exists() {
        println!("{} does not exist; nothing to uninstall", home.display());
        return Ok(());
    }
    let _lock = (!o.dry_run).then(|| lock(home)).transpose()?;
    let events = selected_hook_events(o);
    let hooks_plan = if !events.is_empty() {
        Some(if o.uninstall {
            hooks::plan_uninstall_events(home, &events, o.exe.as_deref())?
        } else {
            hooks::plan_install_events(home, &events, o.exe.as_deref())?
        })
    } else {
        None
    };
    if o.uninstall {
        if let Some(hp) = hooks_plan {
            hp.apply(o.dry_run)?;
        }
        if stage_selected(o, 1) {
            apply_s1_uninstall(home, o.dry_run)?;
        }
    } else {
        if stage_selected(o, 1) {
            apply_s1_install(home, o)?;
        }
        if let Some(hp) = hooks_plan {
            hp.apply(o.dry_run)?;
        }
    }
    if o.hooks && !o.dry_run {
        hooks::trust_step(home);
    }
    Ok(())
}

pub(super) fn selected_hook_events(o: &Opts) -> Vec<hooks::HookEvent> {
    let (s2, s3) = (stage_selected(o, 2), stage_selected(o, 3));
    let raw = if o.uninstall {
        [
            s3.then_some(hooks::HookEvent::Stop),
            s2.then_some(hooks::HookEvent::SessionStart),
        ]
    } else {
        [
            s2.then_some(hooks::HookEvent::SessionStart),
            s3.then_some(hooks::HookEvent::Stop),
        ]
    };
    raw.into_iter().flatten().collect()
}

pub(super) fn stage_selected(o: &Opts, stage: u8) -> bool {
    if o.uninstall {
        o.stage.is_none_or(|s| s == stage)
    } else {
        match stage {
            1 => true,
            2 => o.hooks,
            3 => o.stop_hook,
            _ => false,
        }
    }
}

pub(super) fn lock(home: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(home).map_err(|e| io_err("create", home, e))?;
    let path = home.join(LOCK);
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io_err("open", &path, e))?;
    file.lock().map_err(|e| io_err("lock", &path, e))?;
    Ok(file)
}

pub(super) fn io_err(what: &str, path: &Path, e: std::io::Error) -> String {
    format!("cannot {what} {}: {e}", path.display())
}

pub(super) fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err("read", path, e)),
    }
}

pub(super) fn payload_by_sha(digest: &str) -> Option<&'static [u8]> {
    PAYLOAD
        .iter()
        .find(|(_, c)| sha(c.as_bytes()) == digest)
        .map(|(_, c)| c.as_bytes())
}

pub(super) fn load_manifest(home: &Path) -> Result<Manifest, String> {
    let path = home.join(MANIFEST);
    match read(&path)? {
        None => Ok(Manifest::default()),
        Some(b) => serde_json::from_slice(&b).map_err(|e| {
            format!(
                "{} is not a valid install manifest ({e}); repair or remove it, then rerun",
                path.display()
            )
        }),
    }
}

pub(super) fn render_manifest(m: &Manifest) -> Option<String> {
    (!m.files.is_empty()).then(|| serde_json::to_string_pretty(m).expect("serializes") + "\n")
}

pub(super) fn save_manifest(home: &Path, m: &Manifest) -> Result<(), String> {
    let path = home.join(MANIFEST);
    let existing = read(&path)?;
    match render_manifest(m) {
        None => existing
            .map(|_| fs::remove_file(&path).map_err(|e| io_err("remove", &path, e)))
            .transpose()
            .map(|_| ()),
        Some(t) if existing.as_deref() == Some(t.as_bytes()) => Ok(()),
        Some(t) => write_atomic(&path, t.as_bytes()),
    }
}

/// Same-directory temp file, fsync, rename; keeps existing mode or 0644.
pub(super) fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = dest.parent().expect("destinations are under the home");
    fs::create_dir_all(dir).map_err(|e| io_err("create", dir, e))?;
    let mode = fs::metadata(dest)
        .map(|m| m.permissions().mode() & 0o7777)
        .unwrap_or(0o644);
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| io_err("write in", dir, e))?;
    tmp.write_all(bytes)
        .and_then(|()| {
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(mode))
        })
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| io_err("write", dest, e))?;
    tmp.persist(dest)
        .map_err(|e| io_err("rename onto", dest, e.error))?;
    Ok(())
}

/// Copy `file` to `<file><suffix>` unless that backup already exists.
pub(super) fn backup_once(file: &Path, suffix: &str) -> Result<(), String> {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    let bak = PathBuf::from(name);
    let bytes = fs::read(file).map_err(|e| io_err("read", file, e))?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&bak)
    {
        Ok(mut f) => f
            .write_all(&bytes)
            .and_then(|()| f.sync_all())
            .map_err(|e| io_err("write", &bak, e)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(io_err("create", &bak, e)),
    }
}

fn confined(rel: &str) -> bool {
    let p = Path::new(rel);
    matches!(p.components().next(), Some(Component::Normal(t)) if t == "skills" || t == "agents")
        && p.components().all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Stage1Act {
    Write(&'static [u8]),
    ForceReplace(&'static [u8]),
    Remove,
}

pub(super) struct Stage1Step {
    pub rel: String,
    pub pre: Option<String>,
    pub planned: Option<String>,
    pub act: Stage1Act,
}

pub(super) struct Stage1Plan {
    pub steps: Vec<Stage1Step>,
    pub pre_manifest: Option<String>,
    pub planned_manifest: Option<String>,
    pub manifest_mutates: bool,
    pub pre_manifest_data: Manifest,
    pub refused: Vec<&'static str>,
    pub msgs: Vec<String>,
}

pub(super) fn plan_stage1_install(
    home: &Path,
    force: bool,
    dry_run: bool,
) -> Result<Stage1Plan, String> {
    let pre_manifest =
        read(&home.join(MANIFEST))?.map(|b| String::from_utf8_lossy(&b).into_owned());
    let pre_data = load_manifest(home)?;
    let (mut next, mut steps, mut refused, mut msgs) =
        (pre_data.clone(), Vec::new(), Vec::new(), Vec::new());
    let w = if dry_run { "would " } else { "" };

    for (rel, content) in PAYLOAD {
        let cur = read(&home.join(rel))?;
        let pre = cur.as_deref().map(sha);
        let want = sha(content.as_bytes());
        match cur {
            None => {
                msgs.push(format!("  {w}install {rel}"));
                steps.push(Stage1Step {
                    rel: rel.into(),
                    pre,
                    planned: Some(want.clone()),
                    act: Stage1Act::Write(content.as_bytes()),
                });
                next.files.insert(rel.into(), want);
            }
            Some(b) if b == content.as_bytes() => {
                if pre_data.files.contains_key(rel) {
                    msgs.push(format!("  unchanged {rel}"));
                    next.files.insert(rel.into(), want);
                } else {
                    msgs.push(format!(
                        "  unchanged (identical copy, not installer-owned; left unowned) {rel}"
                    ));
                }
            }
            Some(b) if pre_data.files.get(rel).is_some_and(|d| *d == sha(&b)) => {
                msgs.push(format!("  {w}update {rel}"));
                steps.push(Stage1Step {
                    rel: rel.into(),
                    pre,
                    planned: Some(want.clone()),
                    act: Stage1Act::Write(content.as_bytes()),
                });
                next.files.insert(rel.into(), want);
            }
            Some(_) if force => {
                msgs.push(format!("  {w}replace (original kept as .bak-braind) {rel}"));
                steps.push(Stage1Step {
                    rel: rel.into(),
                    pre,
                    planned: Some(want.clone()),
                    act: Stage1Act::ForceReplace(content.as_bytes()),
                });
                next.files.insert(rel.into(), want);
            }
            Some(_) => {
                msgs.push(format!(
                    "  REFUSED (edited or foreign; --force backs it up and replaces it) {rel}"
                ));
                refused.push(rel);
            }
        }
    }
    let planned_manifest = render_manifest(&next);
    let manifest_mutates = pre_manifest != planned_manifest;
    Ok(Stage1Plan {
        steps,
        pre_manifest,
        planned_manifest,
        manifest_mutates,
        pre_manifest_data: pre_data,
        refused,
        msgs,
    })
}

pub(super) fn plan_stage1_uninstall(home: &Path, dry_run: bool) -> Result<Stage1Plan, String> {
    let pre_manifest =
        read(&home.join(MANIFEST))?.map(|b| String::from_utf8_lossy(&b).into_owned());
    let pre_data = load_manifest(home)?;
    let (mut next, mut steps, mut msgs) = (pre_data.clone(), Vec::new(), Vec::new());
    let w = if dry_run { "would " } else { "" };

    if pre_data.files.is_empty() {
        msgs.push(format!(
            "stage 1: no manifest entries in {}; nothing is installer-owned",
            home.display()
        ));
    } else {
        for (rel, digest) in &pre_data.files {
            if !confined(rel) {
                msgs.push(format!("  kept {rel} (outside skills/ and agents/)"));
                continue;
            }
            match read(&home.join(rel))? {
                None => msgs.push(format!("  dropped {rel} from the manifest (already gone)")),
                Some(cur) if sha(&cur) == *digest => {
                    msgs.push(format!("  {w}remove {rel}"));
                    steps.push(Stage1Step {
                        rel: rel.clone(),
                        pre: Some(digest.clone()),
                        planned: None,
                        act: Stage1Act::Remove,
                    });
                }
                Some(_) => msgs.push(format!(
                    "  kept {rel} (edited; not the bytes the installer wrote)"
                )),
            }
            next.files.remove(rel);
        }
    }
    let planned_manifest = render_manifest(&next);
    let manifest_mutates = pre_manifest != planned_manifest;
    Ok(Stage1Plan {
        steps,
        pre_manifest,
        planned_manifest,
        manifest_mutates,
        pre_manifest_data: pre_data,
        refused: Vec::new(),
        msgs,
    })
}

pub(super) fn refused_err(refused: &[&str]) -> String {
    format!(
        "refused {} file(s) that were edited or are not installer-owned: {}; \
         rerun with --force to back each up as <file>{BACKUP_SUFFIX} and replace it",
        refused.len(),
        refused.join(", ")
    )
}

pub(super) fn remove_stage1_file(home: &Path, rel: &str) -> Result<(), String> {
    let path = home.join(rel);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err("remove", &path, e)),
    }
    if let Some(dir) = path.parent().filter(|d| *d != home) {
        let _ = fs::remove_dir(dir);
        if let Some(top) = dir.parent().filter(|p| *p != home) {
            let _ = fs::remove_dir(top);
        }
    }
    Ok(())
}

fn apply_s1_install(home: &Path, o: &Opts) -> Result<(), String> {
    let plan = plan_stage1_install(home, o.force, o.dry_run)?;
    plan.msgs.iter().for_each(|m| println!("{m}"));
    if o.dry_run {
        if !plan.refused.is_empty() {
            return Err(refused_err(&plan.refused));
        }
        println!("stage 1: dry run, nothing written");
        return Ok(());
    }
    let (mut manifest, mut applied) = (plan.pre_manifest_data, Ok(()));
    for s in &plan.steps {
        let dest = home.join(&s.rel);
        let res = match s.act {
            Stage1Act::ForceReplace(b) => {
                backup_once(&dest, BACKUP_SUFFIX).and_then(|()| write_atomic(&dest, b))
            }
            Stage1Act::Write(b) => write_atomic(&dest, b),
            Stage1Act::Remove => unreachable!(),
        };
        match res {
            Ok(()) => {
                if let Some(d) = &s.planned {
                    manifest.files.insert(s.rel.clone(), d.clone());
                }
            }
            Err(e) => {
                applied = Err(e);
                break;
            }
        }
    }
    save_manifest(home, &manifest)?;
    applied?;
    if !plan.refused.is_empty() {
        return Err(refused_err(&plan.refused));
    }
    println!(
        "stage 1: skills and agent are current in {}",
        home.display()
    );
    Ok(())
}

fn apply_s1_uninstall(home: &Path, dry_run: bool) -> Result<(), String> {
    let plan = plan_stage1_uninstall(home, dry_run)?;
    plan.msgs.iter().for_each(|m| println!("{m}"));
    if plan.pre_manifest_data.files.is_empty() {
        return Ok(());
    }
    if !dry_run {
        for s in &plan.steps {
            remove_stage1_file(home, &s.rel)?;
        }
        let next = plan
            .planned_manifest
            .as_deref()
            .map(|t| serde_json::from_str::<Manifest>(t).expect("valid"))
            .unwrap_or_default();
        save_manifest(home, &next)?;
    }
    println!("stage 1: uninstall complete");
    Ok(())
}
