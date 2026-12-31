//! `braind backup`: every brain, whole, in a git repository.
//!
//! Each brain becomes one archive, `snapshots/<brain>.tar.zst`, holding its
//! `state.sqlite` and `knowledge.lance/`: records with their history, plans,
//! collections, feedback and bus events. The archives are Git LFS files, so
//! git carries pointers and the bytes live in the store, an rclone path.
//! Extracting an archive into `brains/<brain>/` of a stopped daemon restores
//! that brain.
//!
//! It runs beside the daemon and takes no lock. Lance never rewrites a file,
//! so a snapshot hard-links the tables and copies the database, and counts
//! only if neither changed meanwhile. A brain whose content matches the last
//! backup is not archived again, and a run that finds nothing new commits
//! nothing.
//!
//! The order of publication is what makes a pushed commit restorable: the
//! archives reach the store and are compared with it by checksum, and only
//! then is the commit that names them pushed. Every run ends by replacing
//! the `status` branch with one commit saying how it went, which lets
//! something other than this host notice a failure, or a silence.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use brain_core::BrainName;
use brain_store::BraindHome;
use brain_store::partition::{LANCE_DIR, STATE_DB};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

const SCHEMA: &str = "braind-backup/1";
const SNAPSHOTS: &str = "snapshots";
const MANIFEST: &str = "snapshots/manifest.json";
/// The branch the run's outcome replaces.
pub const STATUS_BRANCH: &str = "status";
const STATUS_FILE: &str = "status.json";
/// Attempts at a snapshot nothing wrote to, half a second apart.
const ATTEMPTS: usize = 40;

#[derive(Debug, Clone)]
pub struct BackupOptions {
    /// A checkout of the backup branch, used for nothing else.
    pub repo: PathBuf,
    /// The rclone path of the directory that holds `lfs/objects`.
    pub store: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Archived {
    /// Of the brain's content; equal means there is nothing to back up.
    pub fingerprint: String,
    pub sha256: String,
    pub bytes: u64,
    pub taken_at: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    schema: String,
    brains: BTreeMap<String, Archived>,
}

#[derive(Debug, Default, Serialize)]
pub struct BackupReport {
    pub archived: Vec<String>,
    pub removed: Vec<String>,
    pub unchanged: usize,
    /// The commit the remote branch is at.
    pub commit: String,
    /// Brains left at their previous backup, and why. The rest is published.
    pub failed: BTreeMap<String, String>,
}

fn at(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// Run a program to completion; its error output is the error.
fn run(command: &mut Command) -> Result<String, String> {
    let name = command.get_program().to_string_lossy().to_string();
    let verb = command
        .get_args()
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .map(|a| a.to_string_lossy().to_string())
        .unwrap_or_default();
    let out = command
        .output()
        .map_err(|e| format!("{name}: {e} (is it installed?)"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = stderr.trim().lines().collect();
    let tail = lines[lines.len().saturating_sub(6)..].join("\n");
    Err(format!("{name} {verb} failed ({}): {tail}", out.status))
}

fn git(repo: &Path) -> Command {
    let mut c = Command::new("git");
    // Uploads are this module's, so that they are verified before the push.
    c.current_dir(repo)
        .env("GIT_LFS_SKIP_PUSH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    c
}

/// Every file below `dir` as (relative path, size), sorted.
fn listing(dir: &Path) -> Result<Vec<(PathBuf, u64)>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, u64)>) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(at(dir))? {
            let entry = entry.map_err(at(dir))?;
            let path = entry.path();
            let meta = entry.metadata().map_err(at(&path))?;
            if meta.is_dir() {
                walk(base, &path, out)?;
            } else {
                let rel = path.strip_prefix(base).expect("below the walk's base");
                out.push((rel.to_path_buf(), meta.len()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    if dir.exists() {
        walk(dir, dir, &mut out)?;
    }
    out.sort();
    Ok(out)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(at(path))?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).map_err(at(path))?;
        if n == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

fn link(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(at(parent))?;
    }
    std::fs::hard_link(from, to)
        .or_else(|_| std::fs::copy(from, to).map(|_| ()))
        .map_err(at(from))
}

/// Put one consistent copy of the brain at `brain` into the empty directory
/// `staged`, and return the fingerprint of its content. `Ok(None)` means
/// something wrote to the brain meanwhile.
fn try_snapshot(brain: &Path, staged: &Path) -> Result<Option<String>, String> {
    let state = brain.join(STATE_DB);
    let lance = brain.join(LANCE_DIR);
    let sql = |e: rusqlite::Error| format!("{}: {e}", state.display());
    let conn =
        Connection::open_with_flags(&state, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(sql)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))
        .map_err(sql)?;
    // Moves when another connection commits.
    let version = || conn.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));

    let before = (version().map_err(sql)?, listing(&lance)?);
    let copy = staged.join(STATE_DB);
    conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])
        .map_err(sql)?;
    for (rel, _) in &before.1 {
        let from = lance.join(rel);
        if let Err(e) = link(&from, &staged.join(LANCE_DIR).join(rel)) {
            // Compaction removed a file of the listing.
            return if from.exists() { Err(e) } else { Ok(None) };
        }
    }
    if before != (version().map_err(sql)?, listing(&lance)?) {
        return Ok(None);
    }

    let mut hash = Sha256::new();
    hash.update(sha256_file(&copy)?);
    // Lance names a file once, so the names and sizes stand for the bytes.
    for (rel, bytes) in &before.1 {
        hash.update(format!("\n{bytes} {}", rel.display()));
    }
    Ok(Some(format!("{:x}", hash.finalize())))
}

/// [`try_snapshot`] until nothing interferes, into a directory of its own
/// below `staging`.
fn snapshot(brain: &Path, staging: &Path) -> Result<(tempfile::TempDir, String), String> {
    if brain.join(crate::reembed::REEMBED_OLD).exists() {
        return Err("an interrupted `braind reembed` must be finished first".into());
    }
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let dir = tempfile::tempdir_in(staging).map_err(at(staging))?;
        if let Some(fingerprint) = try_snapshot(brain, dir.path())? {
            return Ok((dir, fingerprint));
        }
    }
    Err(format!(
        "written to throughout {ATTEMPTS} attempts at a snapshot"
    ))
}

fn archive_path(repo: &Path, brain: &str) -> PathBuf {
    repo.join(SNAPSHOTS).join(format!("{brain}.tar.zst"))
}

fn archive(staged: &Path, to: &Path) -> Result<(), String> {
    let parent = to.parent().expect("archives are below snapshots/");
    std::fs::create_dir_all(parent).map_err(at(parent))?;
    // Beside its destination, so that an interrupted run leaves no archive
    // that looks whole.
    let partial = to.with_extension("partial");
    let out = Command::new("tar")
        .args(["--zstd", "--sort=name", "--mtime=@0", "--owner=0"])
        .args(["--group=0", "--numeric-owner", "-cf"])
        .arg(&partial)
        .arg("-C")
        .arg(staged)
        .arg(".")
        .output()
        .map_err(|e| format!("tar: {e} (is it installed?)"))?;
    // 1 is "changed as we read it": the daemon dropped its own link to a
    // table file, whose bytes are the same. Anything worse is 2.
    if !matches!(out.status.code(), Some(0 | 1)) {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("tar failed ({}): {}", out.status, why.trim()));
    }
    std::fs::rename(&partial, to).map_err(at(to))
}

fn read_manifest(repo: &Path) -> Result<Manifest, String> {
    let path = repo.join(MANIFEST);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let m: Manifest =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            if m.schema != SCHEMA {
                return Err(format!("{}: schema {:?}", path.display(), m.schema));
            }
            Ok(m)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Manifest {
            schema: SCHEMA.into(),
            ..Default::default()
        }),
        Err(e) => Err(at(&path)(e)),
    }
}

/// Archive what changed into the checkout, without touching git.
fn collect(home: &BraindHome, repo: &Path) -> Result<BackupReport, String> {
    let (brains, unaddressable) = crate::knowledge_sync::discover_brains(home)?;
    let mut manifest = read_manifest(repo)?;
    let mut report = BackupReport::default();
    for dir in unaddressable {
        report
            .failed
            .insert(dir, "no brain name can address this directory".into());
    }
    // An empty home is a wrong path or an unmounted disk, never a reason to
    // drop every archive.
    if brains.is_empty() {
        return Err(format!("no brains under {}", home.brains_dir().display()));
    }
    // On the brains' filesystem, where the tables can be hard-linked.
    let staging = tempfile::Builder::new()
        .prefix(".backup-")
        .tempdir_in(home.root())
        .map_err(at(home.root()))?;
    for name in &brains {
        let key = name.to_string();
        if let Err(e) = back_up(home, name, repo, staging.path(), &mut manifest, &mut report) {
            report.failed.insert(key, e);
        }
    }
    let gone: Vec<String> = manifest
        .brains
        .keys()
        .filter(|k| !brains.iter().any(|b| b.as_str() == k.as_str()))
        .filter(|k| !report.failed.contains_key(*k))
        .cloned()
        .collect();
    for key in gone {
        let path = archive_path(repo, &key);
        if path.exists() {
            std::fs::remove_file(&path).map_err(at(&path))?;
        }
        manifest.brains.remove(&key);
        report.removed.push(key);
    }
    if !(report.archived.is_empty() && report.removed.is_empty()) {
        let path = repo.join(MANIFEST);
        let text = serde_json::to_string_pretty(&manifest).expect("a map of strings");
        std::fs::write(&path, text + "\n").map_err(at(&path))?;
    }
    Ok(report)
}

fn back_up(
    home: &BraindHome,
    name: &BrainName,
    repo: &Path,
    staging: &Path,
    manifest: &mut Manifest,
    report: &mut BackupReport,
) -> Result<(), String> {
    let key = name.to_string();
    let (staged, fingerprint) = snapshot(&home.brain_dir(name), staging)?;
    let to = archive_path(repo, &key);
    if to.exists()
        && manifest
            .brains
            .get(&key)
            .is_some_and(|a| a.fingerprint == fingerprint)
    {
        report.unchanged += 1;
        return Ok(());
    }
    archive(staged.path(), &to)?;
    manifest.brains.insert(
        key.clone(),
        Archived {
            fingerprint,
            sha256: sha256_file(&to)?,
            bytes: std::fs::metadata(&to).map_err(at(&to))?.len(),
            taken_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        },
    );
    report.archived.push(key);
    Ok(())
}

/// Commit, store the archives, verify them there, then push the commit. It
/// also finishes a run that committed and got no further.
fn publish(options: &BackupOptions, branch: &str, report: &mut BackupReport) -> Result<(), String> {
    let repo = &options.repo;
    run(git(repo).args(["add", "--all", "--", SNAPSHOTS]))?;
    if !run(git(repo).args(["diff", "--cached", "--name-only"]))?.is_empty() {
        let message = format!(
            "backup: {} archived, {} removed, {} unchanged",
            report.archived.len(),
            report.removed.len(),
            report.unchanged
        );
        run(git(repo).args(["commit", "--quiet", "-m", &message]))?;
    }
    report.commit = run(git(repo).args(["rev-parse", "HEAD"]))?;
    let remote_ref = format!("refs/heads/{branch}");
    let remote = run(git(repo).args(["ls-remote", "origin", &remote_ref]))?;
    if remote.split_whitespace().next() == Some(&report.commit) {
        return Ok(());
    }
    let objects = PathBuf::from(run(git(repo).args(["rev-parse", "--absolute-git-dir"]))?)
        .join("lfs")
        .join("objects");
    let store = format!("{}/lfs/objects", options.store.trim_end_matches('/'));
    for verb in ["copy", "check"] {
        let mut c = Command::new("rclone");
        c.arg(verb).arg(&objects).arg(&store);
        // Without a terminal to log in at, a dead login must be an error.
        c.args(["--retries", "3", "--no-traverse"]);
        if verb == "check" {
            c.arg("--one-way");
        }
        run(&mut c).map_err(|e| format!("storing archives in {store}: {e}"))?;
    }
    run(git(repo).args(["push", "--quiet", "origin", &format!("HEAD:{remote_ref}")]))?;
    // The store has them, and the checkout keeps the current ones.
    run(git(repo).args(["lfs", "prune", "--force"]))?;
    Ok(())
}

/// Replace the status branch with one commit describing the outcome.
fn publish_status(repo: &Path, outcome: &Result<BackupReport, String>) -> Result<(), String> {
    let ok = matches!(outcome, Ok(r) if r.failed.is_empty());
    let status = json!({
        "schema": SCHEMA,
        "ok": ok,
        "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        "error": outcome.as_ref().err(),
        "report": outcome.as_ref().ok(),
    });
    let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, format!("{status:#}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let blob = run(git(repo).args(["hash-object", "-w", "--"]).arg(file.path()))?;
    let mut tree_in = tempfile::tempfile().map_err(|e| e.to_string())?;
    std::io::Write::write_all(
        &mut tree_in,
        format!("100644 blob {blob}\t{STATUS_FILE}\n").as_bytes(),
    )
    .and_then(|()| std::io::Seek::rewind(&mut tree_in))
    .map_err(|e| e.to_string())?;
    let tree = run(git(repo).arg("mktree").stdin(tree_in))?;
    let title = if ok { "backup ok" } else { "backup FAILED" };
    let commit = run(git(repo).args(["commit-tree", &tree, "-m", title]))?;
    run(git(repo).args([
        "push",
        "--quiet",
        "--force",
        "origin",
        &format!("{commit}:refs/heads/{STATUS_BRANCH}"),
    ]))?;
    Ok(())
}

fn attempt(home: &BraindHome, options: &BackupOptions) -> Result<BackupReport, String> {
    let repo = &options.repo;
    let branch = run(git(repo).args(["symbolic-ref", "--short", "HEAD"]))?;
    if branch == STATUS_BRANCH {
        return Err(format!("{} is on the status branch", repo.display()));
    }
    // Without the filter, archives would be committed into git itself.
    let probe = format!("{SNAPSHOTS}/x.tar.zst");
    if !run(git(repo).args(["check-attr", "filter", "--", &probe]))?.ends_with(": lfs") {
        return Err(format!(
            "{}: .gitattributes does not send {SNAPSHOTS}/**/*.tar.zst through Git LFS",
            repo.display()
        ));
    }
    let mut report = collect(home, repo)?;
    publish(options, &branch, &mut report)?;
    Ok(report)
}

/// Back up every brain that changed. An error means that nothing new, or
/// not everything, was published; the status branch says so too.
pub fn backup(home: &BraindHome, options: &BackupOptions) -> Result<BackupReport, String> {
    let outcome = attempt(home, options);
    let told = publish_status(&options.repo, &outcome);
    match (outcome, told) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(e)) => Err(format!("backed up, but could not report it: {e}")),
        (Err(e), Ok(())) => Err(e),
        (Err(e), Err(s)) => Err(format!("{e}\nand could not report it: {s}")),
    }
}
