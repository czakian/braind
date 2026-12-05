//! `braind install codex`: the codex client's installer.
//!
//! Stage 1 (the default) installs the nine skills and the `braind-agent`
//! definition, embedded in this binary, into `$CODEX_HOME` (default
//! `~/.codex`). Ownership is a digest manifest, `.braind-codex-manifest.json`
//! with schema `{"files":{"<rel>":"<sha256>"}}` (the schema the live host
//! already holds): the installer only ever replaces or deletes bytes it can
//! prove it wrote, and an edited copy is kept and reported. One flock on
//! `.braind-install.lock` covers a whole operation. Every write is a
//! same-directory temp file, fsync, rename.
//!
//! Deliberately absent (accepted residuals, plan/braind-hooks:01M8ZTDYZ9HX34ST3ZAFXQGP5B):
//! intent/pending records and crash-recovery machinery. A rename leaves each
//! file whole, and a rerun is idempotent.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::hooks;
use sha2::{Digest, Sha256};

const MANIFEST: &str = ".braind-codex-manifest.json";
const LOCK: &str = ".braind-install.lock";
const BACKUP_SUFFIX: &str = ".bak-braind";

/// The order `--uninstall` (no `--stage`) removes stages in: highest first,
/// so a stage never outlives what it builds on. Item 75 (stage 3, the Stop
/// hook) extends this to `[3, 2, 1]`; this is the one place that order lives.
const UNINSTALL_ORDER: [u8; 2] = [2, 1];

const USAGE: &str = "usage: braind install codex [--hooks] [--dry-run] [--force]\n       \
     braind install codex --uninstall [--stage 1|2] [--dry-run]";

/// `(destination relative to $CODEX_HOME, bytes)` for each path, embedded from
/// the same path under clients/codex (repo root is four levels up).
macro_rules! embed {
    ($($rel:literal),* $(,)?) => {
        [$(($rel, include_str!(concat!("../../../../clients/codex/", $rel)))),*]
    };
}

/// The stage-1 payload: the nine skills and the agent definition.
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

#[derive(Default, Serialize, Deserialize)]
struct Manifest {
    #[serde(default)]
    files: BTreeMap<String, String>,
}

#[derive(Default)]
struct Opts {
    hooks: bool,
    dry_run: bool,
    force: bool,
    uninstall: bool,
    stage: Option<u8>,
    /// Hidden `--exe <path>`: the binary M names (tests, relocation).
    exe: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--hooks" => o.hooks = true,
            "--dry-run" => o.dry_run = true,
            "--force" => o.force = true,
            "--uninstall" => o.uninstall = true,
            "--stage" => {
                o.stage = Some(match it.next().map(String::as_str) {
                    Some("1") => 1,
                    Some("2") => 2,
                    _ => return Err(format!("--stage takes 1 or 2\n{USAGE}")),
                })
            }
            "--exe" => o.exe = it.next().map(PathBuf::from),
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    if o.uninstall && o.hooks {
        return Err(format!(
            "--uninstall does not take --hooks (use --stage)\n{USAGE}"
        ));
    }
    if o.stage.is_some() && !o.uninstall {
        return Err(format!("--stage applies to --uninstall\n{USAGE}"));
    }
    if o.uninstall && o.force {
        return Err(format!("--force does not apply to --uninstall\n{USAGE}"));
    }
    Ok(o)
}

/// `$CODEX_HOME`, else `~/.codex`; a CODEX_HOME that is set but empty would
/// silently resolve to the current directory, so it is refused.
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
            .ok_or_else(|| "neither CODEX_HOME nor HOME is set".to_string()),
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let home = codex_home()?;
    if o.uninstall && !home.exists() {
        println!("{} does not exist; nothing to uninstall", home.display());
        return Ok(());
    }
    // A dry run writes nothing, the lock file included.
    let _lock = if o.dry_run { None } else { Some(lock(&home)?) };
    let selected = |stage: u8| {
        if o.uninstall {
            o.stage.is_none_or(|s| s == stage)
        } else {
            stage == 1 || o.hooks
        }
    };
    // Stage 2 is planned (read-only, every refusal decided) before any stage
    // writes, so a refused run leaves hooks.json, its record and the skills alone.
    let mut hooks_plan = None;
    if selected(2) {
        let m = hooks::hook_command(o.exe.as_deref())?;
        hooks_plan = Some(if o.uninstall {
            hooks::plan_uninstall(&home, &m)?
        } else {
            hooks::plan_install(&home, &m)?
        });
    }
    let order: &[u8] = if o.uninstall {
        &UNINSTALL_ORDER
    } else {
        &[1, 2]
    };
    for &stage in order.iter().filter(|s| selected(**s)) {
        match (stage, o.uninstall) {
            (1, false) => install(&home, &o)?,
            (1, true) => uninstall(&home, o.dry_run)?,
            _ => hooks_plan
                .take()
                .expect("stage 2 was planned")
                .apply(o.dry_run)?,
        }
    }
    if o.hooks && !o.dry_run {
        hooks::trust_step(&home);
    }
    Ok(())
}

fn lock(home: &Path) -> Result<fs::File, String> {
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

/// File bytes, `None` when absent. Anything else unreadable (a directory in
/// the way, permissions) is an error, never a guess.
pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_err("read", path, e)),
    }
}

fn load_manifest(home: &Path) -> Result<Manifest, String> {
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

/// Persist the manifest; an unchanged one is not rewritten, and an empty one
/// is never created (and is removed when nothing remains owned).
fn save_manifest(home: &Path, m: &Manifest) -> Result<(), String> {
    let path = home.join(MANIFEST);
    let existing = read(&path)?;
    if m.files.is_empty() {
        return match existing {
            Some(_) => fs::remove_file(&path).map_err(|e| io_err("remove", &path, e)),
            None => Ok(()),
        };
    }
    let mut text = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    text.push('\n');
    if existing.as_deref() == Some(text.as_bytes()) {
        return Ok(());
    }
    write_atomic(&path, text.as_bytes())
}

/// Same-directory temp file, fsync, rename. An existing file's mode is
/// kept; a new one is 0644.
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

#[derive(Clone, Copy, PartialEq)]
enum Act {
    /// Absent: write and record.
    Write,
    /// Bytes equal the recorded digest: replace and record the new digest.
    Replace,
    /// Bytes already equal the payload and the file is installer-owned.
    Current,
    /// Bytes equal the payload but were never recorded: left unowned.
    Unowned,
    /// Anything else: refused and reported.
    Refuse,
    /// Anything else under --force: backed up once, replaced, recorded.
    ForceReplace,
}

fn install(home: &Path, o: &Opts) -> Result<(), String> {
    let mut manifest = load_manifest(home)?;
    let mut refused = Vec::new();
    let mut applied = Ok(());
    for (rel, content) in PAYLOAD {
        let dest = home.join(rel);
        let want = sha(content.as_bytes());
        let act = match read(&dest) {
            Err(e) => {
                applied = Err(e);
                break;
            }
            Ok(None) => Act::Write,
            Ok(Some(cur)) if cur == content.as_bytes() => {
                if manifest.files.contains_key(rel) {
                    Act::Current
                } else {
                    Act::Unowned
                }
            }
            Ok(Some(cur)) if manifest.files.get(rel).is_some_and(|d| *d == sha(&cur)) => {
                Act::Replace
            }
            Ok(Some(_)) if o.force => Act::ForceReplace,
            Ok(Some(_)) => Act::Refuse,
        };
        let (verb, mutates) = match act {
            Act::Write => ("install", true),
            Act::Replace => ("update", true),
            Act::Current => ("unchanged", false),
            Act::Unowned => (
                "unchanged (identical copy, not installer-owned; left unowned)",
                false,
            ),
            Act::Refuse => (
                "REFUSED (edited or foreign; --force backs it up and replaces it)",
                false,
            ),
            Act::ForceReplace => ("replace (original kept as .bak-braind)", true),
        };
        println!(
            "  {}{verb} {rel}",
            if mutates && o.dry_run { "would " } else { "" }
        );
        match act {
            Act::Refuse => refused.push(rel),
            Act::Unowned => {}
            Act::Current => {
                manifest.files.insert(rel.to_string(), want);
            }
            Act::Write | Act::Replace | Act::ForceReplace if o.dry_run => {}
            Act::Write | Act::Replace | Act::ForceReplace => {
                let step = if act == Act::ForceReplace {
                    backup_once(&dest, BACKUP_SUFFIX)
                } else {
                    Ok(())
                }
                .and_then(|()| write_atomic(&dest, content.as_bytes()));
                match step {
                    Ok(()) => {
                        manifest.files.insert(rel.to_string(), want);
                    }
                    Err(e) => {
                        applied = Err(e);
                        break;
                    }
                }
            }
        }
    }
    // Record what was written even when a later file failed, so a rerun
    // sees it as installer-owned.
    if !o.dry_run {
        save_manifest(home, &manifest)?;
    }
    applied?;
    if !refused.is_empty() {
        return Err(format!(
            "refused {} file(s) that were edited or are not installer-owned: {}; \
             rerun with --force to back each up as <file>{BACKUP_SUFFIX} and replace it",
            refused.len(),
            refused.join(", ")
        ));
    }
    if o.dry_run {
        println!("stage 1: dry run, nothing written");
    } else {
        println!(
            "stage 1: skills and agent are current in {}",
            home.display()
        );
    }
    Ok(())
}

/// Copy `file` to `<file>.bak-braind` unless that backup already exists: the
/// first backup holds the user's original and is never overwritten.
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

/// Only paths of the managed trees are ever touched; a hand-edited manifest
/// naming anything else is reported and left alone.
fn confined(rel: &str) -> bool {
    let p = Path::new(rel);
    let mut parts = p.components();
    matches!(parts.next(), Some(Component::Normal(t)) if t == "skills" || t == "agents")
        && p.components().all(|c| matches!(c, Component::Normal(_)))
}

fn uninstall(home: &Path, dry_run: bool) -> Result<(), String> {
    let mut manifest = load_manifest(home)?;
    if manifest.files.is_empty() {
        println!(
            "stage 1: no manifest entries in {}; nothing is installer-owned",
            home.display()
        );
        return Ok(());
    }
    let would = if dry_run { "would " } else { "" };
    for (rel, digest) in manifest.files.clone() {
        if !confined(&rel) {
            println!("  kept {rel} (outside skills/ and agents/)");
            continue;
        }
        let path = home.join(&rel);
        match read(&path)? {
            None => println!("  dropped {rel} from the manifest (already gone)"),
            Some(cur) if sha(&cur) == digest => {
                println!("  {would}remove {rel}");
                if !dry_run {
                    fs::remove_file(&path).map_err(|e| io_err("remove", &path, e))?;
                    // Emptied skill directories go; a non-empty one stays.
                    if let Some(dir) = path.parent().filter(|_| rel.starts_with("skills/")) {
                        let _ = fs::remove_dir(dir);
                    }
                }
            }
            Some(_) => println!("  kept {rel} (edited; not the bytes the installer wrote)"),
        }
        manifest.files.remove(&rel);
    }
    if !dry_run {
        save_manifest(home, &manifest)?;
    }
    println!("stage 1: uninstall complete");
    Ok(())
}
