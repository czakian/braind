//! Host-user-wide coordination domain for local Lean/Aeneas replay concurrency.
//!
//! Files stored under `<coord_dir>` (default:
//! `${XDG_STATE_HOME:-$HOME/.local/state}/braind-coord`, mode `0700`):
//! - `coord.toml` — authoritative `max_concurrent_replays` across all homes
//! - `replay-<slot>.lock` — permanent `flock` slot inodes (never unlinked)
//! - `budget-<scope>.json` / `.lock` — usage ledgers for decision profiles with
//!   finite [`crate::budget`] caps
//!
//! Live decision-model calls are not throttled unless a profile configures a
//! cap; upstream OpenAI/Gemini account spend and rate limits govern live API
//! usage directly.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{DecideError, Result};

pub const COORD_DIR_ENV: &str = "BRAIND_COORD_DIR";
pub const COORD_CONFIG_FILE: &str = "coord.toml";
pub const DEFAULT_MAX_CONCURRENT_REPLAYS: usize = 1;
pub const MAX_ALLOWED_CONCURRENT_REPLAYS: usize = 64;
const LOCK_POLL_MS: u64 = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CoordConfig {
    pub max_concurrent_replays: usize,
}

impl Default for CoordConfig {
    fn default() -> Self {
        Self {
            max_concurrent_replays: DEFAULT_MAX_CONCURRENT_REPLAYS,
        }
    }
}

impl CoordConfig {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.max_concurrent_replays < 1
            || self.max_concurrent_replays > MAX_ALLOWED_CONCURRENT_REPLAYS
        {
            return Err(format!(
                "coord.toml max_concurrent_replays must be in 1..={MAX_ALLOWED_CONCURRENT_REPLAYS}, got {}",
                self.max_concurrent_replays
            ));
        }
        Ok(())
    }

    pub fn load(coord_dir: &Path) -> std::result::Result<Self, String> {
        let path = coord_dir.join(COORD_CONFIG_FILE);
        let cfg: CoordConfig = match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => CoordConfig::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        cfg.validate().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(cfg)
    }
}

/// Resolve the host-user-wide coordination directory.
/// Precedence: `explicit` > `BRAIND_COORD_DIR` env >
/// `${XDG_STATE_HOME:-$HOME/.local/state}/braind-coord`.
pub fn resolve_coord_dir(explicit: Option<&Path>) -> Result<PathBuf> {
    let dir = if let Some(p) = explicit {
        p.to_path_buf()
    } else if let Some(env_dir) = std::env::var_os(COORD_DIR_ENV).filter(|s| !s.is_empty()) {
        PathBuf::from(env_dir)
    } else if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
        PathBuf::from(xdg).join("braind-coord")
    } else if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        PathBuf::from(home).join(".local/state/braind-coord")
    } else {
        return Err(DecideError::Config(
            "cannot resolve coordination directory: set BRAIND_COORD_DIR, XDG_STATE_HOME, or HOME"
                .into(),
        ));
    };
    ensure_coord_dir(&dir)?;
    Ok(dir)
}

fn ensure_coord_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|e| {
        DecideError::Config(format!(
            "cannot create coordination dir {}: {e}",
            dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(dir).map_err(|e| {
            DecideError::Config(format!(
                "cannot stat coordination dir {}: {e}",
                dir.display()
            ))
        })?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| {
                DecideError::Config(format!(
                    "cannot chmod 0700 coordination dir {}: {e}",
                    dir.display()
                ))
            })?;
        }
    }
    Ok(())
}

pub(crate) fn open_lock_file(path: &Path) -> std::result::Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(path)
        .map_err(|e| format!("cannot open lock file {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = file.metadata() {
            if meta.permissions().mode() & 0o077 != 0 {
                let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(file)
}

#[cfg(unix)]
fn try_flock_ex(file: &File) -> std::result::Result<bool, String> {
    use std::os::unix::io::AsRawFd;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EWOULDBLOCK) => return Ok(false),
            Some(libc::EINTR) => continue,
            _ => return Err(format!("flock(LOCK_EX|LOCK_NB) failed: {err}")),
        }
    }
}

/// Held exclusive lock on `<coord_dir>/replay-<slot>.lock`. Released when dropped.
#[derive(Debug)]
pub struct ReplaySlotGuard {
    pub slot: usize,
    pub max_slots: usize,
    pub lock_path: PathBuf,
    _file: File,
}

impl ReplaySlotGuard {
    /// Borrow idle capacity without ever queuing behind another replay while
    /// already holding a slot. Each extra worker must hold its own guard.
    pub fn try_acquire_sibling(&self) -> std::result::Result<Option<Self>, String> {
        let dir = self.lock_path.parent().expect("slot file has a parent");
        #[cfg(unix)]
        {
            // Queued primary requests have priority over starting another
            // mutant. This probe never blocks a running replay. Release the
            // probe immediately so other idle slots can be borrowed too.
            if !try_flock_ex(&open_lock_file(&dir.join("waiting-primaries.lock"))?)? {
                return Ok(None);
            }
        }
        try_slot(dir, self.max_slots)
    }
}

fn try_slot(dir: &Path, max_slots: usize) -> std::result::Result<Option<ReplaySlotGuard>, String> {
    for slot in 0..max_slots {
        let lock_path = dir.join(format!("replay-{slot}.lock"));
        let file = open_lock_file(&lock_path)?;
        #[cfg(unix)]
        let acquired = try_flock_ex(&file)?;
        #[cfg(not(unix))]
        let acquired = true;
        if acquired {
            return Ok(Some(ReplaySlotGuard {
                slot,
                max_slots,
                lock_path,
                _file: file,
            }));
        }
    }
    Ok(None)
}

/// Acquire one replay slot from `<coord_dir>`'s authoritative replay pool.
///
/// If `home_override` specifies a `max_concurrent_replays` value different from
/// `<coord_dir>/coord.toml` (default `1` when absent), refuses loudly before
/// acquiring any slot.
pub fn acquire_replay_slot(
    coord_dir: &Path,
    home_override: Option<(usize, &Path)>,
    timeout: Duration,
) -> std::result::Result<ReplaySlotGuard, String> {
    ensure_coord_dir(coord_dir).map_err(|e| e.to_string())?;
    let cfg = CoordConfig::load(coord_dir)?;
    let max_slots = cfg.max_concurrent_replays;
    let coord_cfg_path = coord_dir.join(COORD_CONFIG_FILE);

    if let Some((override_val, src_path)) = home_override {
        if override_val != max_slots {
            return Err(format!(
                "conflicting max_concurrent_replays: {} requests {override_val}, but authoritative host-user coordination config {} sets {max_slots}; remove the per-home override or update {}",
                src_path.display(),
                coord_cfg_path.display(),
                coord_cfg_path.display()
            ));
        }
    }

    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(Instant::now);
    // A shared lock advertises every waiter, including waiters in another
    // CLI or MCP process. The OS releases it on return, timeout or death.
    // Never wait on this file while holding a replay slot.
    #[cfg(unix)]
    let waiting = open_lock_file(&coord_dir.join("waiting-primaries.lock"))?;
    #[cfg(unix)]
    let mut announced = false;

    loop {
        if let Some(guard) = try_slot(coord_dir, max_slots)? {
            return Ok(guard);
        }
        #[cfg(unix)]
        if !announced {
            match waiting.try_lock_shared() {
                Ok(()) => announced = true,
                Err(fs::TryLockError::WouldBlock) => {}
                Err(e) => return Err(format!("cannot announce replay wait: {e}")),
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out after {:?} waiting for a free replay slot in {} ({max_slots} slot(s))",
                timeout,
                coord_dir.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(LOCK_POLL_MS));
    }
}

#[cfg(all(test, unix))]
#[test]
fn queued_primaries_precede_siblings_without_stranding_capacity() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("coord.toml"),
        "max_concurrent_replays = 2\n",
    )
    .unwrap();
    let primary = acquire_replay_slot(dir.path(), None, Duration::ZERO).unwrap();
    let waiter = open_lock_file(&dir.path().join("waiting-primaries.lock")).unwrap();
    waiter.try_lock_shared().unwrap();
    assert!(primary.try_acquire_sibling().unwrap().is_none());
    let next = acquire_replay_slot(dir.path(), None, Duration::ZERO).unwrap();
    drop(waiter);
    assert!(primary.try_acquire_sibling().unwrap().is_none());
    drop(next);
    assert!(primary.try_acquire_sibling().unwrap().is_some());
}
