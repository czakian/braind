//! The PINNED tree fingerprint, byte-compatible with run_arm.py
//! `fingerprint_tree` (lines 102-125): walk following symlinks; key = relative
//! path with `/`; value = lowercase sha256 hex of the file. Only a dangling
//! symlink gets the sentinel; every other IO error is fatal. The aggregate is
//! sha256 of `rel NUL value` rows sorted by rel, joined by `\n`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const DANGLING: &str = "UNREADABLE:FileNotFoundError";

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            return Ok(format!("{:x}", h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
    /// A symlink whose target does not exist.
    Dangling,
}

pub struct Entry {
    /// Path relative to the walk root, `/`-separated.
    pub rel: String,
    pub path: PathBuf,
    pub kind: Kind,
}

/// Visit every entry under `root`, following symlinks, parents before their
/// children, siblings in name order. Errors other than a dangling link (and any
/// directory cycle or non-regular file) abort the walk.
pub fn walk_followed(
    root: &Path,
    visit: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<(), String> {
    let md = fs::metadata(root).map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    if !md.is_dir() {
        return Err(format!("{} is not a directory", root.display()));
    }
    walk_dir(root, "", &mut Vec::new(), visit)
}

fn walk_dir(
    dir: &Path,
    prefix: &str,
    ancestors: &mut Vec<PathBuf>,
    visit: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<(), String> {
    let canon = fs::canonicalize(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    if ancestors.contains(&canon) {
        return Err(format!("directory cycle at {}", dir.display()));
    }
    ancestors.push(canon);
    let mut names = Vec::new();
    for e in fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))? {
        let e = e.map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|n| format!("non-UTF-8 file name {n:?} in {}", dir.display()))?;
        names.push(name);
    }
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let rel = format!("{prefix}{name}");
        let kind = match fs::metadata(&path) {
            Ok(m) if m.is_dir() => Kind::Dir,
            Ok(m) if m.is_file() => Kind::File,
            Ok(_) => {
                return Err(format!(
                    "{} is not a regular file or directory",
                    path.display()
                ))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) =>
            {
                Kind::Dangling
            }
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        visit(&Entry {
            rel: rel.clone(),
            path: path.clone(),
            kind,
        })?;
        if kind == Kind::Dir {
            walk_dir(&path, &format!("{rel}/"), ancestors, visit)?;
        }
    }
    ancestors.pop();
    Ok(())
}

pub struct Fingerprint {
    pub files: BTreeMap<String, String>,
    pub aggregate: String,
}

pub fn aggregate(files: &BTreeMap<String, String>) -> String {
    let rows: Vec<String> = files.iter().map(|(rel, v)| format!("{rel}\0{v}")).collect();
    sha256_hex(rows.join("\n").as_bytes())
}

pub fn fingerprint_tree(root: &Path) -> Result<Fingerprint, String> {
    let mut files = BTreeMap::new();
    walk_followed(root, &mut |e| {
        match e.kind {
            Kind::Dir => {}
            Kind::File => {
                files.insert(e.rel.clone(), sha256_file(&e.path)?);
            }
            Kind::Dangling => {
                files.insert(e.rel.clone(), DANGLING.to_string());
            }
        }
        Ok(())
    })?;
    let aggregate = aggregate(&files);
    Ok(Fingerprint { files, aggregate })
}

/// Which paths differ between two per-file digest maps, capped at ten per kind.
pub fn diff_names(
    expected: &BTreeMap<String, String>,
    actual: &BTreeMap<String, String>,
) -> String {
    let take = |v: Vec<&String>| {
        v.into_iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let changed = expected
        .iter()
        .filter(|(k, v)| actual.get(*k).is_some_and(|a| a != *v))
        .map(|(k, _)| k)
        .collect();
    let missing = expected
        .keys()
        .filter(|k| !actual.contains_key(*k))
        .collect();
    let extra = actual
        .keys()
        .filter(|k| !expected.contains_key(*k))
        .collect();
    [("changed", changed), ("missing", missing), ("extra", extra)]
        .into_iter()
        .filter(|(_, v): &(&str, Vec<&String>)| !v.is_empty())
        .map(|(label, v)| format!("{label}: {}", take(v)))
        .collect::<Vec<_>>()
        .join("; ")
}
