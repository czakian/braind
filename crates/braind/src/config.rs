//! Minimal daemon config (DESIGN-v1 §2): `~/.braind/config.toml`.
//! Unknown keys are refused loudly — a typo must never silently revert a
//! setting to its default.

use std::path::Path;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub daemon: DaemonConfig,
    pub model: ModelConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DaemonConfig {
    pub bind: String,
    pub port: u16,
    /// Idle sessions expire after this many seconds (expiry only costs the
    /// client a re-attach).
    pub session_ttl_secs: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        DaemonConfig {
            bind: "127.0.0.1".into(),
            port: 27246,
            session_ttl_secs: 24 * 3600,
        }
    }
}

/// The host model pin (§5.1): one geometry per host; every attached
/// partition must match it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ModelConfig {
    pub model: String,
    pub revision: String,
    pub dim: usize,
}

impl Default for ModelConfig {
    fn default() -> Self {
        ModelConfig {
            model: "BAAI/bge-m3".into(),
            revision: "main".into(),
            dim: 1024,
        }
    }
}

impl Config {
    /// Load from `<home>/config.toml`; a missing file is the defaults, a
    /// malformed or unknown-keyed file is a loud error.
    pub fn load(home: &Path) -> Result<Config, String> {
        let path = home.join("config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}
