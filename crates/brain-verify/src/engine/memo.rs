//! Local memoization of handwritten Lean rejections. The private
//! coordination directory and installed toolchain are trusted, just like
//! the tools running under this user. Rejection records are separate from
//! the audited receipt history used by LocalReplay.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    check_negative_expectation, evaluate_negative_module_step, read_bounded_file, sha256_hex,
    CmdOutcome, Result, MAX_OUTPUT_BYTES,
};
use crate::manifest::{NegativeMutationSpec, VerifyManifest};

pub(super) struct Memo {
    dir: PathBuf,
    context: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Rejection {
    pub module: String,
    pub outcome: CmdOutcome,
}

pub(super) struct Entry {
    path: PathBuf,
    key: String,
}

// Lean resolves imports in these trees even when no source file changed.
// Track local file identities and kernel-maintained change times (including
// same-size rewrites and replacements). Never follow directory links recursively.
// An unsupported host or an unreadable tree disables reuse for this replay.
#[cfg(unix)]
pub(super) fn stamp(path: &Path, digest: &mut Sha256) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    if meta.is_dir() {
        if path.is_symlink() {
            return Err(std::io::Error::other("linked library directory"));
        }
        let mut children = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        children.sort_unstable_by_key(|e| e.file_name());
        for child in children {
            stamp(&child.path(), digest)?;
        }
    } else {
        let bytes = path.as_os_str().as_encoded_bytes();
        digest.update(bytes.len().to_le_bytes());
        digest.update(bytes);
        digest.update(meta.dev().to_le_bytes());
        digest.update(meta.ino().to_le_bytes());
        digest.update(meta.len().to_le_bytes());
        digest.update(meta.ctime().to_le_bytes());
        digest.update(meta.ctime_nsec().to_le_bytes());
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn toolchain_stamp(lean: &Path, cwd: &Path, backend: &str) -> Option<[u8; 32]> {
    let prefix = super::probe_tool(lean, &["--print-prefix"], Some(cwd)).version?;
    let mut digest = Sha256::new();
    let prefix = Path::new(&prefix);
    stamp(lean, &mut digest).ok()?;
    stamp(&prefix.join("bin/lean"), &mut digest).ok()?;
    let libs = prefix.join("lib/lean");
    let mut paths: Vec<_> = std::env::split_paths(backend).collect();
    if !paths.contains(&libs) {
        paths.push(libs);
    }
    for path in paths {
        if !path.is_absolute() {
            return None;
        }
        if path.try_exists().ok()? {
            stamp(&path, &mut digest).ok()?;
        }
    }
    Some(digest.finalize().into())
}

#[cfg(not(unix))]
pub(super) fn toolchain_stamp(_: &Path, _: &Path, _: &str) -> Option<[u8; 32]> {
    None
}

impl Memo {
    /// The context binds the immutable input snapshot and effective toolchain.
    /// Never key on scratch paths, scheduling order or worker count.
    pub fn new(coord: &Path, context: impl Serialize) -> Result<Self> {
        let dir = coord.join("negative-cache-v1");
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            context: sha256_hex(&serde_json::to_vec(&context)?),
        })
    }

    pub fn entry(
        &self,
        mutation: &NegativeMutationSpec,
        extraction: Option<String>,
    ) -> Result<Entry> {
        let key = sha256_hex(&serde_json::to_vec(&(&self.context, mutation, extraction))?);
        Ok(Entry {
            path: self.dir.join(&key),
            key,
        })
    }

    /// A translation trace only points to a separately revalidated rejection.
    /// Include the expected module set so the generated-module exclusion can
    /// be reapplied without ever restoring Lean source or compiled artifacts.
    pub fn translation(
        &self,
        mutation: &NegativeMutationSpec,
        translator: &str,
        args: &[String],
        llbc: &[u8],
        generated: &[String],
    ) -> Result<Entry> {
        let key = sha256_hex(&serde_json::to_vec(&(
            "aeneas-trace-v1",
            &self.context,
            mutation,
            translator,
            args,
            sha256_hex(llbc),
            generated,
        ))?);
        Ok(Entry {
            path: self.dir.join(format!("aeneas-{key}")),
            key,
        })
    }
}

/// Only publish after checking the rejection and the expectation. A trace
/// alone is never sufficient for a hit, even if the corresponding record
/// gets evicted or corrupted between a lookup and the next replay.
pub(super) fn publish_trace(trace: Option<(Entry, String)>) {
    if let Some((key, digest)) = trace {
        if let Err(e) = key.store(&digest) {
            eprintln!("cannot save Aeneas translation trace: {e}");
        }
    }
}

impl Entry {
    pub(super) fn receipt(dir: &Path, key: String) -> Self {
        Self {
            path: dir.join(&key),
            key,
        }
    }

    // Bind the diagnostics to the exact key, so truncated, corrupted or
    // misplaced files miss. This checksum does not authenticate the user.
    fn checksum(&self, bytes: &[u8]) -> [u8; 32] {
        Sha256::new()
            .chain_update(self.key.as_bytes())
            .chain_update(bytes)
            .finalize()
            .into()
    }

    pub fn invalidate(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn read<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        if !self.path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let bytes = read_bounded_file(&self.path, MAX_OUTPUT_BYTES * 2).ok()?;
        let (digest, body) = bytes.split_at_checked(32)?;
        if !crate::bytes_equal(digest, &self.checksum(body)) {
            return None;
        }
        serde_json::from_slice(body).ok()
    }

    /// Replay today's process, severity, generated-module and expectation
    /// gates on the original Lean output. Any doubt forces a fresh run.
    pub fn matches(
        &self,
        manifest: &VerifyManifest,
        neg: &NegativeMutationSpec,
        generated: &[String],
        plan: Option<&super::imports::Plan>,
    ) -> bool {
        let Some(record) = self.read::<Rejection>() else {
            return false;
        };
        let Some(idx) = manifest
            .lean_modules
            .iter()
            .position(|m| m.name == record.module)
        else {
            return false;
        };
        let expected = neg.expect_substring.as_deref();
        let Ok(Some((records, raw))) = evaluate_negative_module_step(
            &neg.name,
            &record.module,
            generated,
            record.outcome,
            expected,
            Some(&manifest.obligations),
        ) else {
            return false;
        };
        plan.is_none_or(|p| p.validate(neg, idx, &records).is_ok())
            && expected
                .is_none_or(|s| check_negative_expectation(&records, &raw, s, &neg.name).is_ok())
    }

    pub fn translated_digest(&self) -> Option<String> {
        self.read::<String>()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    pub fn store(&self, value: &impl Serialize) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        if body.len() + 32 > MAX_OUTPUT_BYTES * 2 {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        tmp.write_all(&self.checksum(&body))?;
        tmp.write_all(&body)?;
        tmp.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn library_changes_invalidate_even_when_size_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Example.olean");
        let read = || {
            let mut hash = Sha256::new();
            stamp(dir.path(), &mut hash).unwrap();
            hash.finalize()
        };
        fs::write(&file, b"old").unwrap();
        let before = read();
        assert_eq!(before, read());
        fs::write(dir.path().join("new"), b"new").unwrap();
        fs::rename(dir.path().join("new"), &file).unwrap();
        assert_ne!(before, read());
    }

    #[test]
    fn only_a_matching_revalidated_rejection_can_hit() {
        let dir = tempfile::tempdir().unwrap();
        let memo = Memo::new(dir.path(), "policy-v1").unwrap();
        let manifest: VerifyManifest = toml::from_str(
            r#"
            schema = "brain-verify/manifest@2"
            name = "memo"
            copy_sources = ["Proof.lean"]
            [[lean_modules]]
            name = "Proof"
            [[negatives]]
            name = "counter"
            file = "Proof.lean"
            find = "5"
            replace = "6"
            expect_substring = "is false"
        "#,
        )
        .unwrap();
        let neg = &manifest.negatives[0];
        let entry = memo.entry(neg, Some("extraction".into())).unwrap();
        let mut record = Rejection {
            module: "Proof".into(),
            outcome: CmdOutcome {
                success: false, exit_code: 1, timed_out: false, killed_by_signal: false,
                stdout: r#"{"severity":"error","kind":"[anonymous]","data":"Tactic `decide` proved that the proposition\n  5 = 6\nis false"}"#.into(),
                stderr: String::new(), stdout_truncated: false, stderr_truncated: false, pipes_open: false,
            },
        };
        entry.store(&record).unwrap();
        assert!(entry.matches(&manifest, neg, &[], None));
        assert!(!entry.matches(&manifest, neg, &["Proof".into()], None));
        let mut changed = neg.clone();
        changed.expect_substring = Some("another diagnostic".into());
        assert!(!entry.matches(&manifest, &changed, &[], None));

        let other = Memo::new(dir.path(), "policy-v2").unwrap();
        for different in [
            memo.entry(neg, Some("other".into())).unwrap(),
            memo.entry(&changed, Some("extraction".into())).unwrap(),
            other.entry(neg, Some("extraction".into())).unwrap(),
        ] {
            assert_ne!(entry.path, different.path);
            fs::copy(&entry.path, &different.path).unwrap();
            assert!(!different.matches(&manifest, neg, &[], None));
        }

        // An unchanged mutation must still miss after any translation input
        // changes. A damaged trace can only force a new translation.
        let args = vec!["-sequential".into()];
        let modules = vec!["Kernels.lean".into()];
        let trace = memo
            .translation(neg, "bin", &args, b"llbc", &modules)
            .unwrap();
        let digest = sha256_hex(b"generated lean");
        trace.store(&digest).unwrap();
        assert_eq!(trace.translated_digest().as_deref(), Some(digest.as_str()));
        for different in [
            memo.translation(neg, "bin2", &args, b"llbc", &modules),
            memo.translation(neg, "bin", &[], b"llbc", &modules),
            memo.translation(neg, "bin", &args, b"LLBC", &modules),
            memo.translation(neg, "bin", &args, b"llbc", &[]),
            memo.translation(&changed, "bin", &args, b"llbc", &modules),
            other.translation(neg, "bin", &args, b"llbc", &modules),
        ] {
            let different = different.unwrap();
            assert_ne!(trace.path, different.path);
            fs::copy(&trace.path, &different.path).unwrap();
            assert!(different.translated_digest().is_none());
        }
        trace.invalidate().unwrap();
        assert!(trace.translated_digest().is_none());

        let original = record.outcome.stdout.clone();
        for invalid in [
            original.replace("[anonymous]", "linter.unusedVariables"),
            original.replace("Tactic", "Docstring mismatch\\nTactic"),
        ] {
            record.outcome.stdout = invalid;
            entry.store(&record).unwrap();
            assert!(!entry.matches(&manifest, neg, &[], None));
        }
        record.outcome.stdout = original;
        record.outcome.timed_out = true;
        entry.store(&record).unwrap();
        assert!(!entry.matches(&manifest, neg, &[], None));
        record.outcome.timed_out = false;
        record.outcome.stdout.push_str("\ninvalid diagnostic");
        entry.store(&record).unwrap();
        assert!(!entry.matches(&manifest, neg, &[], None));
    }
}
