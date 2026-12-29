//! CLI and MCP coordination. A check can reuse a complete, previously
//! audited receipt. Only a replay may construct a new receipt. Never load
//! compiled objects, translation output or executable code from history.

use super::*;
use std::num::NonZeroUsize;

pub struct LocalReplay<'a> {
    pub config: &'a ProveRsConfig,
    pub config_path: &'a Path,
    pub coord: &'a Path,
    pub jobs: Option<NonZeroUsize>,
    pub memoize: bool,
    pub refresh: bool,
}

#[derive(Default, Serialize)]
pub struct ReplayProfile {
    pub reused_receipt: bool,
    pub cache: &'static str,
    pub phase_ms: BTreeMap<&'static str, u64>,
    pub diagnostic_hits: usize,
    pub translation_hits: usize,
    pub elapsed_ms: u64,
}

impl ReplayProfile {
    pub(super) fn mark(&mut self, phase: &'static str, clock: &mut Instant) {
        self.phase_ms
            .insert(phase, clock.elapsed().as_millis() as u64);
        *clock = Instant::now();
    }
}

#[derive(Serialize, Deserialize)]
struct Prior {
    installation: String,
    receipt: VerificationReceipt,
}

struct History {
    entry: memo::Entry,
    // Held before a host slot, so identical checks wait without occupying
    // all slots needed for the producer's negative controls.
    _guard: fs::File,
}

#[cfg(unix)]
fn history(coord: &Path, root: &Path, rel: &str, wait: Duration) -> Result<History> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    let dir = coord.join("audited-receipts-v1");
    if !dir.exists() {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)?;
    }
    let meta = dir.symlink_metadata()?;
    // Same local trust boundary as the installed tools. Do not accept
    // shared cache directories or take a symlink from a checkout.
    if !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
        || dir.canonicalize()?.starts_with(root)
    {
        return Err(VerifyError::Toolchain(
            "receipt history must be private and outside the repository".into(),
        ));
    }
    let key = sha256_hex(&serde_json::to_vec(&(root, rel))?);
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .read(true)
        .write(true)
        .open(dir.join(format!("{key}.lock")))?;
    let start = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if start.elapsed() < wait => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(fs::TryLockError::WouldBlock) if !wait.is_zero() => {
                return Err(VerifyError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for an identical proof check",
                )));
            }
            Err(e) => return Err(VerifyError::Io(e.into())),
        }
    }
    Ok(History {
        entry: memo::Entry::receipt(&dir, key),
        _guard: lock,
    })
}

#[cfg(not(unix))]
fn history(_: &Path, _: &Path, _: &str, _: Duration) -> Result<History> {
    Err(VerifyError::Toolchain(
        "no local installation fingerprint on this host".into(),
    ))
}

// Re-resolve elan in a scratch directory with only the requested pin. Use
// the same sanitized PATH and Lake search path as a fresh replay. Fingerprint
// compiler installations even when the reported versions are unchanged.
#[cfg(unix)]
fn installation(
    snapshot: &Snapshot,
    rust: bool,
    opts: &ReplayOptions,
    shared: bool,
) -> Option<String> {
    let scratch = tempfile::Builder::new()
        .prefix("brain-check-")
        .tempdir_in(scratch_parent(false))
        .ok()?;
    let cwd = scratch.path();
    fs::write(cwd.join("lean-toolchain"), &snapshot.toolchain_bytes).ok()?;
    let data = resolve_data_dir(opts.data_dir.as_deref()).ok()?;
    let lean = resolve_toolchain_bin_checked("lean", "check pin").ok()?;
    let lake = resolve_toolchain_bin_checked("lake", "check backend").ok()?;
    let lp = lean_path(&data, cwd).ok()?;
    let backend = lp.strip_prefix(&format!("{}:", cwd.display()))?;
    let stamp = memo::toolchain_stamp(&lean, cwd, backend)?;
    let env = build_sanitized_env(&[]);
    let mut digest = Sha256::new();
    digest.update(
        serde_json::to_vec(&(
            REPLAY_POLICY_VERSION,
            DEFAULT_AENEAS_PIN,
            &env,
            stamp,
            backend,
            shared,
            opts.memory_mib,
            opts.timeout_secs,
            &snapshot.manifest_sha256,
            &snapshot.source_shas,
        ))
        .ok()?,
    );
    memo::stamp(&lake, &mut digest).ok()?;
    if rust {
        let pin = data.join(DEFAULT_AENEAS_PIN);
        for file in ["charon", "charon-driver", "aeneas", "rust-toolchain"] {
            memo::stamp(&pin.join(file), &mut digest).ok()?;
        }
        // Charon resolves rustup in its own sanitized environment, which
        // can put ~/.cargo/bin ahead of the caller's PATH.
        let (_, path) = env.iter().find(|(key, _)| key == "PATH")?;
        let rustup = search_toolchain_bin("rustup", Some(path.as_ref()), None, cwd).0?;
        memo::stamp(&rustup, &mut digest).ok()?;
        // Match Charon's explicit rustup run. Running a bare rustc inside
        // the distribution would try to install unrelated optional targets.
        let toolchain: toml::Value =
            toml::from_str(&fs::read_to_string(pin.join("rust-toolchain")).ok()?).ok()?;
        let channel = toolchain.get("toolchain")?.get("channel")?.as_str()?;
        let sysroot = PathBuf::from(
            probe_tool(
                &rustup,
                &["run", channel, "rustc", "--print", "sysroot"],
                Some(cwd),
            )
            .version?,
        );
        if !sysroot.is_absolute() {
            return None;
        }
        memo::stamp(&sysroot.join("bin/rustc"), &mut digest).ok()?;
        memo::stamp(&sysroot.join("lib"), &mut digest).ok()?;
    }
    Some(format!("{:x}", digest.finalize()))
}

#[cfg(not(unix))]
fn installation(_: &Snapshot, _: bool, _: &ReplayOptions, _: bool) -> Option<String> {
    None
}

struct Pending {
    history: History,
    fingerprint: String,
    snapshot: Snapshot,
    rust: bool,
    shared: bool,
}

impl Pending {
    fn same_inputs(&self, receipt: &VerificationReceipt) -> bool {
        receipt.manifest_path == self.snapshot.manifest_rel
            && receipt.manifest_sha256 == self.snapshot.manifest_sha256
            && receipt.source_shas == self.snapshot.source_shas
    }

    fn load(&self, root: &Path) -> std::result::Result<VerificationReceipt, &'static str> {
        let saved = self
            .history
            .entry
            .read::<Prior>()
            .ok_or("absent_or_corrupt")?;
        if !self.same_inputs(&saved.receipt) {
            return Err("inputs_changed");
        }
        if saved.installation != self.fingerprint {
            return Err("installation_or_settings_changed");
        }
        if !check_receipt_freshness_on_disk(&saved.receipt, root).is_ok_and(|f| f.fresh) {
            return Err("failed_freshness");
        }
        Ok(saved.receipt)
    }

    fn store(self, opts: &ReplayOptions, receipt: &VerificationReceipt) -> Result<()> {
        if self.same_inputs(receipt)
            && installation(&self.snapshot, self.rust, opts, self.shared).as_ref()
                == Some(&self.fingerprint)
        {
            self.history.entry.store(&Prior {
                installation: self.fingerprint,
                receipt: receipt.clone(),
            })?;
        }
        Ok(())
    }
}

impl LocalReplay<'_> {
    fn prepare(
        &self,
        path: &Path,
        root: &Path,
        opts: &ReplayOptions,
        shared: bool,
        wait: Duration,
        profile: &mut ReplayProfile,
    ) -> Result<Option<Pending>> {
        if !self.memoize || !opts.run_negatives {
            profile.cache = "disabled";
            return Ok(None);
        }
        // A checkout-local coordinator may still run ordinary replays, but
        // must never serve as a trusted source of complete receipts.
        if self
            .coord
            .canonicalize()
            .is_ok_and(|dir| dir.starts_with(root))
        {
            profile.cache = "history_unavailable";
            return Ok(None);
        }
        let (_, rel) = crate::resolve_contained_manifest(path, root)?;
        let start = Instant::now();
        let history = match history(self.coord, root, &rel, wait) {
            Ok(h) => h,
            Err(VerifyError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Err(VerifyError::Io(e));
            }
            Err(e) if self.refresh && self.coord.join("audited-receipts-v1").is_dir() => {
                return Err(e)
            }
            Err(_) => {
                profile.cache = "history_unavailable";
                return Ok(None);
            }
        };
        profile
            .phase_ms
            .insert("history_wait", start.elapsed().as_millis() as u64);
        if self.refresh {
            history.entry.invalidate()?;
        }
        let (manifest, snapshot) = capture_snapshot(path, root)?;
        if manifest.audit.is_none() || manifest.comparator.is_some() || snapshot.manifest_rel != rel
        {
            profile.cache = "ineligible";
            return Ok(None);
        }
        let rust = manifest.rust_extract.is_some();
        let Some(fingerprint) = installation(&snapshot, rust, opts, shared) else {
            profile.cache = "unavailable_fingerprint";
            return Ok(None);
        };
        Ok(Some(Pending {
            history,
            fingerprint,
            snapshot,
            rust,
            shared,
        }))
    }

    pub fn run(
        &self,
        manifest_path: &Path,
        repo: &Path,
        opts: &ReplayOptions,
        check: bool,
    ) -> Result<(VerificationReceipt, ReplayProfile)> {
        let start = Instant::now();
        let mut clock = start;
        let mut profile = ReplayProfile::default();
        let root = validate_trusted_repo_root(repo, self.config)?;
        let host = brain_decide::CoordConfig::load(self.coord).map_err(VerifyError::Toolchain)?;
        if let Some(limit) = self.config.max_concurrent_replays {
            if limit != host.max_concurrent_replays {
                return Err(VerifyError::Toolchain(format!(
                    "conflicting max_concurrent_replays: {} requests {limit}, but host coordination sets {}",
                    self.config_path.display(), host.max_concurrent_replays)));
            }
        }
        if self.refresh && !self.memoize {
            return Err(VerifyError::InvalidManifest(
                "refresh requires memoize".into(),
            ));
        }
        if check && !opts.run_negatives {
            return Err(VerifyError::InvalidManifest(
                "check requires all negative controls".into(),
            ));
        }
        let timeout = Duration::from_secs(opts.timeout_secs);
        let wait = if check || self.refresh {
            timeout
        } else {
            Duration::ZERO
        };
        let pending = self.prepare(
            manifest_path,
            &root,
            opts,
            host.max_concurrent_replays > 1,
            wait,
            &mut profile,
        )?;
        clock += Duration::from_millis(profile.phase_ms.get("history_wait").copied().unwrap_or(0));
        if let Some(cache) = &pending {
            profile.cache = if self.refresh {
                "refresh"
            } else if !check {
                "replay"
            } else {
                match cache.load(&root) {
                    Err(reason) => reason,
                    Ok(receipt) => {
                        profile.cache = "hit";
                        profile.reused_receipt = true;
                        profile.mark("validation", &mut clock);
                        profile.elapsed_ms = start.elapsed().as_millis() as u64;
                        return Ok((receipt, profile));
                    }
                }
            };
        }
        profile.mark("validation", &mut clock);
        let slot = brain_decide::acquire_replay_slot(
            self.coord,
            self.config
                .max_concurrent_replays
                .map(|n| (n, self.config_path)),
            timeout,
        )
        .map_err(VerifyError::Toolchain)?;
        profile.mark("slot_wait", &mut clock);
        let workers = ReplayWorkers {
            slot: &slot,
            jobs: self.jobs,
            memoize: self.memoize,
            refresh: self.refresh,
        };
        let receipt = replay_profiled(
            manifest_path,
            &root,
            opts,
            self.config,
            Some(workers),
            &mut profile,
        )?;
        drop(slot);
        clock = Instant::now();
        if check || pending.is_some() {
            let fresh = check_receipt_freshness_on_disk(&receipt, &root).is_ok_and(|f| f.fresh);
            if check && !fresh {
                return Err(VerifyError::InvalidReceipt(
                    "check requires a complete proof matching the current files".into(),
                ));
            }
            if let Some(cache) = pending.filter(|_| fresh) {
                if let Err(e) = cache.store(opts, &receipt) {
                    eprintln!("could not save audited receipt: {e}");
                }
            }
        }
        profile.mark("publication", &mut clock);
        profile.elapsed_ms = start.elapsed().as_millis() as u64;
        Ok((receipt, profile))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn receipt_history_is_private_scoped_and_exclusive() {
        let repo = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let open = |manifest| history(state.path(), repo.path(), manifest, Duration::ZERO);
        let h = open("a.toml").unwrap();
        h.entry.store(&"a").unwrap();
        assert!(open("a.toml").is_err());
        assert!(open("b.toml").unwrap().entry.read::<String>().is_none());
        drop(h);
        let next = open("a.toml").unwrap();
        assert_eq!(next.entry.read::<String>().unwrap(), "a");
        next.entry.invalidate().unwrap();
        assert!(next.entry.read::<String>().is_none());
        drop(next);
        let dir = state.path().join("audited-receipts-v1");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(open("a.toml").is_err());
        assert!(history(repo.path(), repo.path(), "a.toml", Duration::ZERO).is_err());
        let elsewhere = tempfile::tempdir().unwrap();
        let dir = elsewhere.path().join("audited-receipts-v1");
        symlink(state.path(), &dir).unwrap();
        assert!(history(elsewhere.path(), repo.path(), "a.toml", Duration::ZERO).is_err());
    }
}
