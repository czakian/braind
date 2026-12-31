//! braind v1: one thin daemon per host serving brain partitions over MCP
//! (DESIGN-v1 §8). A serving layer only — no scheduler, no maintenance
//! jobs, no telemetry sidecars; its stores are crash-safe by construction,
//! so killing it at any moment loses nothing.

pub mod backup;
pub mod bridge;
pub mod bus;
pub mod client;
pub mod config;
pub mod corpus;
#[cfg(feature = "grpc")]
pub mod grpc;
pub mod hook;
pub mod install;
pub mod knowledge_sync;
pub mod markdown;
pub mod marker;
pub mod mcp;
pub mod migrate;
pub mod projection;
pub mod reembed;
#[cfg(feature = "grpc")]
pub mod session_stream;
#[cfg(feature = "grpc")]
pub mod shim;
pub mod state;
pub mod tools;
pub mod wake;

use std::fs::File;
use std::path::Path;

/// One daemon per host (DESIGN-v1 §2): a real exclusive flock on
/// `braind.lock`, held for the process lifetime, taken BEFORE any state
/// opens. Returns the held lock file; dropping it releases the lock.
pub fn acquire_daemon_lock(home: &Path) -> std::io::Result<File> {
    std::fs::create_dir_all(home)?;
    let path = home.join("braind.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    file.try_lock().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            format!(
                "another daemon holds {} — refusing a second writer",
                path.display()
            ),
        )
    })?;
    // Diagnostics only; the flock is the exclusion.
    let _ = std::fs::write(&path, std::process::id().to_string());
    Ok(file)
}

/// Constant-time byte comparison for bearer secrets: returns false on
/// empty or mismatched lengths without leaking prefix matches.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Read `<home>/token` if present. Missing file returns `Ok(None)`; an
/// empty or unreadable file returns an error.
pub fn read_token(home: &Path) -> Result<Option<String>, String> {
    let path = home.join("token");
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err(format!("token file {} is empty", path.display()))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Ensure the bearer token exists (0600, created atomically) and return it.
pub fn ensure_token(home: &Path) -> std::io::Result<String> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = home.join("token");
    match std::fs::read_to_string(&path) {
        Ok(t) if !t.trim().is_empty() => {
            // The 0600 guarantee applies to pre-existing files too: a
            // group/world-readable token is a bearer credential leak.
            let mode = std::fs::metadata(&path)?.permissions().mode();
            if mode & 0o077 != 0 {
                tracing::warn!(path = %path.display(), mode = format!("{:o}", mode & 0o777),
                    "token file was too permissive; tightening to 0600");
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
            Ok(t.trim().to_string())
        }
        _ => {
            let token = format!(
                "{}{}",
                ulid::Ulid::new().to_string().to_lowercase(),
                ulid::Ulid::new().to_string().to_lowercase()
            );
            let mut f = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(token.as_bytes())?;
            Ok(token)
        }
    }
}
