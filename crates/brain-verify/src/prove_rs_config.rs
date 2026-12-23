//! `$BRAIND_HOME/prove-rs.toml` configuration — stored separately from
//! `~/.braind/config.toml` so `b869c58` rollback never encounters unknown fields.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, VerifyError};

pub const PROVE_RS_CONFIG_FILE: &str = "prove-rs.toml";
pub const DEFAULT_IR_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_REPLAY_TIMEOUT_SECS: u64 = 180;
pub const DEFAULT_MEMORY_MIB: u32 = 4200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProveRsConfig {
    /// Canonicalized repository roots permitted for local Rust/Cargo/Charon/Aeneas/Kani/Lean execution.
    /// Defaults to empty (fail-closed): every executing call refuses until a root is explicitly trusted.
    pub trusted_repo_roots: Vec<PathBuf>,
    /// Per-step timeout for `inspect_ir` / `check_spec` tool invocations (seconds).
    pub default_ir_timeout_secs: u64,
    /// Maximum per-step timeout for `replay` (seconds).
    pub replay_timeout_secs: u64,
    /// Memory cap in MiB passed to Lean via `-M`.
    pub memory_mib: u32,
    /// Optional per-home assertion of `max_concurrent_replays`. If set and
    /// different from `<coord_dir>/coord.toml`, replay refuses loudly before acquiring a slot.
    pub max_concurrent_replays: Option<usize>,
    /// Optional override for the pinned Lean 4 / Aeneas data directory.
    pub data_dir: Option<PathBuf>,
    /// Optional override for the host-user coordination directory.
    pub coord_dir: Option<PathBuf>,
}

impl Default for ProveRsConfig {
    fn default() -> Self {
        Self {
            trusted_repo_roots: Vec::new(),
            default_ir_timeout_secs: DEFAULT_IR_TIMEOUT_SECS,
            replay_timeout_secs: DEFAULT_REPLAY_TIMEOUT_SECS,
            memory_mib: DEFAULT_MEMORY_MIB,
            max_concurrent_replays: None,
            data_dir: None,
            coord_dir: None,
        }
    }
}

impl ProveRsConfig {
    pub fn validate(&self) -> Result<()> {
        if self.default_ir_timeout_secs == 0 {
            return Err(VerifyError::InvalidManifest(
                "prove-rs.toml default_ir_timeout_secs must be >= 1".into(),
            ));
        }
        if self.replay_timeout_secs == 0 {
            return Err(VerifyError::InvalidManifest(
                "prove-rs.toml replay_timeout_secs must be >= 1".into(),
            ));
        }
        if self.memory_mib < 256 {
            return Err(VerifyError::InvalidManifest(
                "prove-rs.toml memory_mib must be >= 256".into(),
            ));
        }
        if let Some(n) = self.max_concurrent_replays {
            if !(1..=brain_decide::MAX_ALLOWED_CONCURRENT_REPLAYS).contains(&n) {
                return Err(VerifyError::InvalidManifest(format!(
                    "prove-rs.toml max_concurrent_replays must be in 1..={}, got {n}",
                    brain_decide::MAX_ALLOWED_CONCURRENT_REPLAYS
                )));
            }
        }
        Ok(())
    }

    pub fn load(home: &Path) -> Result<(Self, PathBuf)> {
        let path = home.join(PROVE_RS_CONFIG_FILE);
        let cfg: ProveRsConfig = match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| {
                VerifyError::InvalidManifest(format!("{}: {e}", path.display()))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ProveRsConfig::default(),
            Err(e) => {
                return Err(VerifyError::InvalidManifest(format!(
                    "{}: {e}",
                    path.display()
                )));
            }
        };
        cfg.validate()?;
        Ok((cfg, path))
    }

    pub fn resolve_replay_timeout_secs(&self, requested: Option<u64>) -> Result<u64> {
        match requested {
            None => Ok(self.replay_timeout_secs),
            Some(0) => Err(VerifyError::InvalidManifest(
                "replay timeout_secs must be >= 1".into(),
            )),
            Some(t) if t > self.replay_timeout_secs => Err(VerifyError::InvalidManifest(format!(
                "replay timeout_secs {t} exceeds prove-rs.toml replay_timeout_secs ({})",
                self.replay_timeout_secs
            ))),
            Some(t) => Ok(t),
        }
    }
}
