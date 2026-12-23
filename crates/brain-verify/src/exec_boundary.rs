//! Single unified execution boundary for all repository-dependent tool
//! invocations (`inspect_ir`, `triage`, `check_spec`, and `replay`).
//!
//! Security guarantees and explicit limits:
//! - Refuses any `repo_root` whose canonical path does not lie under one of
//!   `ProveRsConfig::trusted_repo_roots` BEFORE spawning any child process.
//! - `argv`-only execution (no shell), strict symbol/package regex checks,
//!   path containment, bounded stdout/stderr and file-artifact reads.
//! - `env_clear()` + explicit allowlist stripping `GEMINI_API_KEY`,
//!   `OPENAI_API_KEY`, `BRAIND_TOKEN`, and all arbitrary ambient variables.
//! - Native Unix `CommandExt::process_group(0)` + unreaped-leader
//!   `kill(-pgid, SIGTERM/SIGKILL)` + pipe EOF timeout.
//!
//! Explicit limit: `env_clear()` prevents accidental credential leakage to
//! child processes; it does NOT sandbox arbitrary code (`build.rs`,
//! proc-macros, `.cargo/config.toml` wrappers) running under the same OS UID.

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::engine::{run_bounded_command_clean_env, CmdOutcome};
use crate::error::{Result, VerifyError};
use crate::prove_rs_config::ProveRsConfig;

pub const MAX_TOOL_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_SOURCE_INPUT_BYTES: usize = 16 * 1024 * 1024;

const ALLOWED_AMBIENT_ENVS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "ELAN_HOME",
    "LANG",
    "LC_ALL",
];

/// Canonicalize `repo_root` and require it to be contained inside one of
/// `cfg.trusted_repo_roots`. Fails closed when `trusted_repo_roots` is empty.
pub fn validate_trusted_repo_root(repo_root: &Path, cfg: &ProveRsConfig) -> Result<PathBuf> {
    if cfg.trusted_repo_roots.is_empty() {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "refusing to run tools in {}: trusted_repo_roots is empty in prove-rs.toml",
            repo_root.display()
        )));
    }
    let canonical_target = fs::canonicalize(repo_root).map_err(|e| {
        VerifyError::UntrustedRepoRoot(format!(
            "cannot canonicalize repo_root {}: {e}",
            repo_root.display()
        ))
    })?;
    if !canonical_target.is_dir() {
        return Err(VerifyError::UntrustedRepoRoot(format!(
            "repo_root {} is not a directory",
            canonical_target.display()
        )));
    }
    for root in &cfg.trusted_repo_roots {
        if let Ok(canon_root) = fs::canonicalize(root) {
            if canonical_target.starts_with(&canon_root) {
                return Ok(canonical_target);
            }
        }
    }
    Err(VerifyError::UntrustedRepoRoot(format!(
        "repo_root {} is outside trusted_repo_roots ({:?}) in prove-rs.toml",
        canonical_target.display(),
        cfg.trusted_repo_roots
    )))
}

/// Validate a Cargo `--package` identifier strictly (`[A-Za-z0-9_-]+`, not leading `-`).
pub fn validate_package_name(pkg: &str) -> Result<()> {
    if pkg.is_empty()
        || pkg.starts_with('-')
        || pkg.len() > 128
        || !pkg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(VerifyError::InvalidManifest(format!(
            "invalid Cargo package name {pkg:?}"
        )));
    }
    Ok(())
}

/// Validate a Rust symbol path passed to `charon --start-from` or matched in IR.
pub fn validate_rust_symbol(symbol: &str) -> Result<()> {
    if symbol.is_empty() || symbol.len() > 256 || symbol.starts_with('-') {
        return Err(VerifyError::InvalidManifest(format!(
            "invalid Rust symbol {symbol:?}"
        )));
    }
    if symbol.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(VerifyError::InvalidManifest(format!(
            "Rust symbol must not contain control or whitespace characters: {symbol:?}"
        )));
    }
    if symbol.contains("..") {
        return Err(VerifyError::InvalidManifest(format!(
            "Rust symbol must not contain '..': {symbol:?}"
        )));
    }
    let valid = symbol
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'<' | b'>' | b',' | b'[' | b']'));
    if !valid {
        return Err(VerifyError::InvalidManifest(format!(
            "Rust symbol contains disallowed characters: {symbol:?}"
        )));
    }
    Ok(())
}

/// Read a generated artifact file with a hard byte ceiling (`MAX_ARTIFACT_BYTES`).
pub fn read_bounded_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if meta.len() > limit as u64 {
        return Err(VerifyError::CommandFailed {
            step: "read_artifact".into(),
            detail: format!(
                "artifact {} size {} exceeds limit {} bytes",
                path.display(),
                meta.len(),
                limit
            ),
        });
    }
    let mut buf = Vec::with_capacity(meta.len().min(limit as u64) as usize);
    let mut limited = file.by_ref().take((limit as u64).saturating_add(1));
    limited.read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err(VerifyError::CommandFailed {
            step: "read_artifact".into(),
            detail: format!(
                "artifact {} exceeded limit {} bytes while reading",
                path.display(),
                limit
            ),
        });
    }
    Ok(buf)
}

/// Build the sanitized environment allowlist for child repository tools.
/// Explicitly excludes `GEMINI_API_KEY`, `OPENAI_API_KEY`, `BRAIND_TOKEN`, and
/// all other ambient variables.
pub fn build_sanitized_env(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut envs = Vec::new();
    let mut path_parts: Vec<PathBuf> = Vec::new();
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        for rel in [".elan/bin", ".local/bin", ".cargo/bin"] {
            let cand = home.join(rel);
            if cand.is_dir() {
                path_parts.push(cand);
            }
        }
    }
    if let Some(existing_path) = env::var_os("PATH") {
        for dir in env::split_paths(&existing_path) {
            if !path_parts.contains(&dir) {
                path_parts.push(dir);
            }
        }
    }
    if let Ok(joined) = env::join_paths(path_parts) {
        envs.push(("PATH".to_string(), joined.to_string_lossy().into_owned()));
    }
    for key in ALLOWED_AMBIENT_ENVS {
        if let Some(val) = env::var_os(key) {
            envs.push(((*key).to_string(), val.to_string_lossy().into_owned()));
        }
    }
    for (k, v) in extra {
        if let Some(pos) = envs.iter().position(|(ek, _)| ek == k) {
            envs[pos].1 = (*v).to_string();
        } else {
            envs.push(((*k).to_string(), (*v).to_string()));
        }
    }
    envs
}

/// Resolve a tool binary from `PATH` or standard user toolchain bins
/// (`~/.elan/bin`, `~/.local/bin`, `~/.cargo/bin`).
pub fn resolve_user_tool(name: &str) -> PathBuf {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join(name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        for rel in [".elan/bin", ".local/bin", ".cargo/bin"] {
            let cand = home.join(rel).join(name);
            if cand.is_file() {
                return cand;
            }
        }
    }
    PathBuf::from(name)
}

/// Execute a repository-dependent tool strictly through the trusted-root gate,
/// `argv`-only invocation, `env_clear()` allowlist, process-group kill, and
/// bounded output capture.
#[allow(clippy::too_many_arguments)]
pub fn execute_trusted_repo_tool(
    repo_root: &Path,
    cfg: &ProveRsConfig,
    program: &Path,
    args: &[String],
    cwd: &Path,
    extra_envs: &[(&str, &str)],
    timeout_secs: u64,
    max_output_bytes: usize,
    step: &str,
) -> Result<CmdOutcome> {
    let _canonical_root = validate_trusted_repo_root(repo_root, cfg)?;
    let envs = build_sanitized_env(extra_envs);
    let env_refs: Vec<(&str, &str)> = envs.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    run_bounded_command_clean_env(
        timeout_secs,
        program,
        args,
        cwd,
        &env_refs,
        max_output_bytes,
        step,
    )
}
