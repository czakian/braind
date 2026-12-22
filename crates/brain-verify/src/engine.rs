//! Disposable Charon -> Aeneas -> Lean 4.36 replay engine, `ProofIndex` audit,
//! negative-control mutant runner, optional `lake comparator --paranoid`,
//! SHA-256 `VerificationReceipt`, and on-disk freshness check.
//!
//! All declared inputs are acquired once into an immutable in-memory snapshot
//! via a containment-checked file descriptor before hashing, baseline replay,
//! or negative-control mutation runs.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Result, VerifyError};
use crate::freshness_kernel::check_receipt_freshness;
use crate::manifest::{
    is_forbidden_artifact_path, validate_comparator_config_bytes, validate_rel_path, AuditSpec,
    RustExtractSpec, VerifyManifest, PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};

pub const DEFAULT_AENEAS_PIN: &str = "b89ab1e";
pub const PROOF_INDEX_LEAN: &str =
    include_str!("../../../clients/lean4/example/ProofIndex.lean");

const MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const PROBE_TIMEOUT_SECS: u64 = 10;
const LEAN_PATH_TIMEOUT_SECS: u64 = 30;
const KILL_GRACE_MS: u64 = 500;
const POLL_INTERVAL_MS: u64 = 10;

#[cfg(unix)]
const SIGTERM: i32 = 15;
#[cfg(unix)]
const SIGKILL: i32 = 9;

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
fn send_pgid_signal(pgid: u32, sig: i32) {
    if let Ok(p) = i32::try_from(pgid) {
        if p > 1 {
            // Negative PID targets the entire process group created via process_group(0).
            // The group leader has not been reaped yet, so pgid cannot be recycled.
            unsafe {
                let _ = kill(-p, sig);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolProbe {
    pub present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchainStatus {
    pub pin: String,
    pub data_dir: Option<String>,
    pub lean: ToolProbe,
    pub lake: ToolProbe,
    pub charon: ToolProbe,
    pub aeneas: ToolProbe,
    pub aeneas_lean_backend: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayOptions {
    pub run_negatives: bool,
    /// Per-subprocess wall-clock timeout in seconds (enforced via `timeout -k 2`
    /// on process groups across replay, probes, and `lake env`).
    pub timeout_secs: u64,
    /// Memory cap in MiB passed to Lean via `-M`. Charon, Aeneas, and Lake
    /// inherit bounded wall-clock timeout and bounded stream capture.
    pub memory_mib: u32,
    pub data_dir: Option<PathBuf>,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            run_negatives: true,
            timeout_secs: 120,
            memory_mib: 4200,
            data_dir: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ToolchainReceipt {
    pub pinned_toolchain_file: String,
    pub lean_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charon_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aeneas_version: Option<String>,
    pub aeneas_pin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimRecord {
    pub theorem: String,
    pub statement: String,
    pub axioms: Vec<String>,
    pub direct_selected_dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ComparatorReport {
    pub config: String,
    pub paranoid: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Receipt emitted by [`replay_manifest`].
///
/// Trust model: `receipt_sha256` is an unkeyed integrity digest detecting
/// accidental corruption or inconsistent edits; it does not authenticate an
/// untrusted producer. To verify untrusted proof claims, re-run
/// [`replay_manifest`] locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VerificationReceipt {
    pub schema: String,
    pub manifest_path: String,
    pub manifest_sha256: String,
    pub source_shas: BTreeMap<String, String>,
    pub toolchain: ToolchainReceipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_index_helper_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_index_sha256: Option<String>,
    pub obligation_digest: String,
    pub claims: Vec<ClaimRecord>,
    pub axioms_union: Vec<String>,
    pub negatives_declared: usize,
    pub negatives_checked: usize,
    pub negatives_passed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparator: Option<ComparatorReport>,
    pub verdict: String,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FreshnessReport {
    pub fresh: bool,
    pub input_count: u32,
    pub manifest_matches: bool,
    pub verdict_proved: bool,
    pub standard_axioms_only: bool,
    pub negatives_passed: bool,
    pub obligation_matches: bool,
    pub all_inputs_match: bool,
    pub drifted_files: Vec<String>,
    pub missing_files: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawProofIndex {
    lean: String,
    claims: Vec<RawProofClaim>,
}

#[derive(Debug, Deserialize)]
struct RawProofClaim {
    theorem: String,
    statement: String,
    axioms: Vec<String>,
    #[serde(rename = "directSelectedDependencies")]
    direct_selected_dependencies: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct CmdOutcome {
    pub(crate) success: bool,
    pub(crate) exit_code: i32,
    pub(crate) timed_out: bool,
    pub(crate) killed_by_signal: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr_truncated: bool,
}

struct Snapshot {
    manifest_rel: String,
    manifest_sha256: String,
    toolchain_norm: String,
    toolchain_bytes: Vec<u8>,
    expected_index_bytes: Option<Vec<u8>>,
    comparator_norm: Option<String>,
    comparator_axioms: Vec<String>,
    files: BTreeMap<String, Vec<u8>>,
    source_shas: BTreeMap<String, String>,
}

enum AuditError {
    Malformed(String),
    SemanticMismatch(String),
}

impl From<AuditError> for VerifyError {
    fn from(err: AuditError) -> Self {
        match err {
            AuditError::Malformed(msg) | AuditError::SemanticMismatch(msg) => {
                VerifyError::AuditFailed(msg)
            }
        }
    }
}

struct AuditResult {
    lean_version: String,
    claims: Vec<ClaimRecord>,
    axioms_union: Vec<String>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn default_data_dir() -> Option<PathBuf> {
    env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/braind/lean4"))
}

fn resolve_data_dir(explicit: Option<&Path>) -> Result<PathBuf> {
    match explicit {
        Some(p) => Ok(p.to_path_buf()),
        None => default_data_dir().ok_or_else(|| {
            VerifyError::Toolchain("HOME is unset and ReplayOptions.data_dir was not provided".into())
        }),
    }
}

fn resolve_tool_binary_for_probe(
    data_dir: Option<&Path>,
    pinned_rel: &str,
    fallback_name: &str,
) -> PathBuf {
    if let Some(dir) = data_dir {
        let candidate = dir.join(DEFAULT_AENEAS_PIN).join(pinned_rel);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(fallback_name)
}

fn require_pinned_binary(data_dir: &Path, name: &str) -> Result<PathBuf> {
    let candidate = data_dir.join(DEFAULT_AENEAS_PIN).join(name);
    if !candidate.is_file() {
        return Err(VerifyError::Toolchain(format!(
            "pinned {name} binary missing at {} (refusing PATH fallback under pin {DEFAULT_AENEAS_PIN})",
            candidate.display()
        )));
    }
    Ok(candidate)
}

fn read_bounded<R: Read>(mut reader: R, limit: usize) -> (Vec<u8>, bool) {
    let mut buf = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = limit.saturating_sub(buf.len());
                if remaining > 0 {
                    let take = n.min(remaining);
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (buf, truncated)
}

pub(crate) fn run_bounded_command(
    timeout_secs: u64,
    program: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(&str, &str)],
    max_output_bytes: usize,
    step: &str,
) -> Result<CmdOutcome> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            VerifyError::Io(e)
        } else {
            VerifyError::CommandFailed {
                step: step.to_string(),
                detail: format!("failed to spawn {}: {e}", program.display()),
            }
        }
    })?;
    let pgid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_handle = thread::spawn(move || {
        let res = match stdout_pipe {
            Some(p) => read_bounded(p, max_output_bytes),
            None => (Vec::new(), false),
        };
        let _ = out_tx.send(res);
    });
    let err_handle = thread::spawn(move || {
        let res = match stderr_pipe {
            Some(p) => read_bounded(p, max_output_bytes),
            None => (Vec::new(), false),
        };
        let _ = err_tx.send(res);
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut out_res: Option<(Vec<u8>, bool)> = None;
    let mut err_res: Option<(Vec<u8>, bool)> = None;
    let mut timed_out = false;

    // Wait for both pipes to hit EOF while keeping the group leader unreaped,
    // so pgid remains valid even if the leader exits while a descendant holds a pipe open.
    loop {
        if out_res.is_none() {
            if let Ok(v) = out_rx.try_recv() {
                out_res = Some(v);
            }
        }
        if err_res.is_none() {
            if let Ok(v) = err_rx.try_recv() {
                err_res = Some(v);
            }
        }
        if out_res.is_some() && err_res.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }

    let mut exit_status = None;
    if !timed_out {
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    exit_status = Some(st);
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
                }
                Err(e) => {
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(VerifyError::CommandFailed {
                        step: step.to_string(),
                        detail: format!("waiting for {}: {e}", program.display()),
                    });
                }
            }
        }
    }

    if timed_out {
        #[cfg(unix)]
        {
            send_pgid_signal(pgid, SIGTERM);
            let grace_deadline = Instant::now() + Duration::from_millis(KILL_GRACE_MS);
            loop {
                if out_res.is_none() {
                    if let Ok(v) = out_rx.try_recv() {
                        out_res = Some(v);
                    }
                }
                if err_res.is_none() {
                    if let Ok(v) = err_rx.try_recv() {
                        err_res = Some(v);
                    }
                }
                if out_res.is_some() && err_res.is_some() {
                    break;
                }
                if Instant::now() >= grace_deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
            }
            if out_res.is_none() || err_res.is_none() || matches!(child.try_wait(), Ok(None)) {
                send_pgid_signal(pgid, SIGKILL);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }
    }

    let status = match exit_status {
        Some(st) => st,
        None => child.wait().map_err(|e| VerifyError::CommandFailed {
            step: step.to_string(),
            detail: format!("waiting for {}: {e}", program.display()),
        })?,
    };
    let _ = out_handle.join();
    let _ = err_handle.join();
    let (stdout_bytes, stdout_truncated) =
        out_res.or_else(|| out_rx.try_recv().ok()).unwrap_or_default();
    let (stderr_bytes, stderr_truncated) =
        err_res.or_else(|| err_rx.try_recv().ok()).unwrap_or_default();

    #[cfg(unix)]
    let (exit_code, killed_by_signal) = {
        use std::os::unix::process::ExitStatusExt;
        let sig = status.signal();
        let code = status.code().unwrap_or_else(|| sig.map_or(-1, |s| 128 + s));
        (code, timed_out || sig.is_some())
    };
    #[cfg(not(unix))]
    let (exit_code, killed_by_signal) = {
        let code = status.code().unwrap_or(-1);
        (code, timed_out || code < 0)
    };

    Ok(CmdOutcome {
        success: status.success() && !timed_out,
        exit_code,
        timed_out,
        killed_by_signal,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        stdout_truncated,
        stderr_truncated,
    })
}

fn require_success(outcome: CmdOutcome, step: &str) -> Result<CmdOutcome> {
    if outcome.timed_out {
        return Err(VerifyError::CommandFailed {
            step: step.to_string(),
            detail: format!(
                "timed out or killed (exit {})\nstdout:\n{}\nstderr:\n{}",
                outcome.exit_code, outcome.stdout, outcome.stderr
            ),
        });
    }
    if outcome.stdout_truncated || outcome.stderr_truncated {
        return Err(VerifyError::CommandFailed {
            step: step.to_string(),
            detail: format!(
                "output exceeded {MAX_OUTPUT_BYTES} byte capture limit (stdout_truncated={}, stderr_truncated={})",
                outcome.stdout_truncated, outcome.stderr_truncated
            ),
        });
    }
    if !outcome.success {
        return Err(VerifyError::CommandFailed {
            step: step.to_string(),
            detail: format!(
                "exit {}\nstdout:\n{}\nstderr:\n{}",
                outcome.exit_code, outcome.stdout, outcome.stderr
            ),
        });
    }
    Ok(outcome)
}

fn probe_tool(binary: &Path, args: &[&str], cwd: Option<&Path>) -> ToolProbe {
    if binary.as_os_str().to_string_lossy().contains('/') && !binary.is_file() {
        return ToolProbe {
            present: false,
            path: None,
            version: None,
            error: Some(format!("binary not found: {}", binary.display())),
        };
    }
    let effective_cwd = cwd.unwrap_or_else(|| Path::new("."));
    let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    match run_bounded_command(
        PROBE_TIMEOUT_SECS,
        binary,
        &owned_args,
        effective_cwd,
        &[],
        MAX_OUTPUT_BYTES,
        "probe",
    ) {
        Ok(out) if out.success && !out.stdout_truncated && !out.stderr_truncated => {
            let stdout = out.stdout.trim();
            let stderr = out.stderr.trim();
            let version = if !stdout.is_empty() {
                stdout.lines().next().map(str::to_string)
            } else {
                stderr.lines().next().map(str::to_string)
            };
            ToolProbe {
                present: true,
                path: Some(binary.display().to_string()),
                version,
                error: None,
            }
        }
        Ok(out) => ToolProbe {
            present: true,
            path: Some(binary.display().to_string()),
            version: None,
            error: Some(if out.timed_out {
                format!("timed out (exit {})", out.exit_code)
            } else if out.stdout_truncated || out.stderr_truncated {
                "probe output exceeded capture limit".into()
            } else {
                format!("exited {}: {}", out.exit_code, out.stderr.trim())
            }),
        },
        Err(VerifyError::Io(e)) if e.kind() == ErrorKind::NotFound => ToolProbe {
            present: false,
            path: None,
            version: None,
            error: Some(e.to_string()),
        },
        Err(e) => ToolProbe {
            present: false,
            path: None,
            version: None,
            error: Some(e.to_string()),
        },
    }
}

/// Inspect local `lean`, `lake`, `charon`, `aeneas`, and backend availability
/// without failing when any tool is absent.
pub fn toolchain_status(data_dir: Option<&Path>) -> ToolchainStatus {
    let default_dir = default_data_dir();
    let effective_dir = data_dir.or(default_dir.as_deref());
    let charon_bin = resolve_tool_binary_for_probe(effective_dir, "charon", "charon");
    let aeneas_bin = resolve_tool_binary_for_probe(effective_dir, "aeneas", "aeneas");
    let backend_exists = effective_dir
        .is_some_and(|d| d.join(DEFAULT_AENEAS_PIN).join("backends/lean").is_dir());

    ToolchainStatus {
        pin: DEFAULT_AENEAS_PIN.to_string(),
        data_dir: effective_dir.map(|d| d.display().to_string()),
        lean: probe_tool(Path::new("lean"), &["--version"], None),
        lake: probe_tool(Path::new("lake"), &["--version"], None),
        charon: probe_tool(&charon_bin, &["version"], None),
        aeneas: probe_tool(&aeneas_bin, &["-version"], None),
        aeneas_lean_backend: backend_exists,
    }
}

fn expected_lean_version(toolchain_text: &str) -> Option<String> {
    let trimmed = toolchain_text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ver = trimmed.rsplit_once(':').map_or(trimmed, |(_, tag)| tag);
    let ver = ver.strip_prefix('v').unwrap_or(ver);
    if ver.is_empty() {
        None
    } else {
        Some(ver.to_string())
    }
}

fn parse_lean_version_output(line: &str) -> Option<String> {
    let rest = line.split("version ").nth(1)?;
    let tok = rest
        .split([',', ')', ' ', '\t'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(tok.to_string())
}

/// Open a repo-relative file once, confirm via the opened file descriptor that
/// its resolved target stays strictly inside `canonical_root`, is a regular
/// file, and is not a forbidden `.llbc`/`.olean` artifact, and return its bytes.
fn acquire_contained_bytes(
    canonical_root: &Path,
    rel_path: &Path,
    label: &str,
) -> Result<(String, Vec<u8>)> {
    let norm = validate_rel_path(rel_path, label)?;
    let candidate = canonical_root.join(&norm);
    let mut file = fs::File::open(&candidate).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            VerifyError::Io(e)
        } else {
            VerifyError::PathViolation(format!("{label}: cannot open {norm:?}: {e}"))
        }
    })?;

    let meta = file.metadata().map_err(|e| {
        VerifyError::PathViolation(format!("{label}: cannot stat {norm:?}: {e}"))
    })?;
    if !meta.is_file() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} is not a regular file"
        )));
    }

    #[cfg(target_os = "linux")]
    let resolved = {
        use std::os::unix::io::AsRawFd;
        let fd_link = format!("/proc/self/fd/{}", file.as_raw_fd());
        let target = fs::read_link(&fd_link).map_err(|e| {
            VerifyError::PathViolation(format!("{label}: cannot verify opened fd for {norm:?}: {e}"))
        })?;
        if target.to_string_lossy().ends_with(" (deleted)") {
            return Err(VerifyError::PathViolation(format!(
                "{label}: path {norm:?} resolved to an unlinked file"
            )));
        }
        target
    };
    #[cfg(not(target_os = "linux"))]
    let resolved = fs::canonicalize(&candidate).map_err(|e| {
        VerifyError::PathViolation(format!("{label}: cannot canonicalize {norm:?}: {e}"))
    })?;

    if !resolved.starts_with(canonical_root) || resolved == canonical_root {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} resolves outside repo_root {}",
            canonical_root.display()
        )));
    }
    if let Some(lower) = is_forbidden_artifact_path(&resolved) {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} resolves to forbidden generated artifact '.{lower}': {}",
            resolved.display()
        )));
    }

    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((norm, bytes))
}

fn acquire_manifest_bytes(canonical_root: &Path, manifest_path: &Path) -> Result<(String, Vec<u8>)> {
    let rel = if manifest_path.is_absolute() {
        let canonical_manifest = fs::canonicalize(manifest_path).map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                VerifyError::Io(e)
            } else {
                VerifyError::PathViolation(format!(
                    "manifest: cannot canonicalize {}: {e}",
                    manifest_path.display()
                ))
            }
        })?;
        canonical_manifest
            .strip_prefix(canonical_root)
            .map_err(|_| {
                VerifyError::PathViolation(format!(
                    "manifest: path {} resolves outside repo_root {}",
                    manifest_path.display(),
                    canonical_root.display()
                ))
            })?
            .to_path_buf()
    } else {
        manifest_path.to_path_buf()
    };
    acquire_contained_bytes(canonical_root, &rel, "manifest_path")
}

fn capture_snapshot(
    manifest_path: &Path,
    repo_root: &Path,
) -> Result<(VerifyManifest, Snapshot)> {
    let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
        VerifyError::PathViolation(format!(
            "manifest: cannot canonicalize repo_root {}: {e}",
            repo_root.display()
        ))
    })?;
    let (manifest_rel, manifest_bytes) = acquire_manifest_bytes(&canonical_root, manifest_path)?;
    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|e| {
        VerifyError::InvalidManifest(format!("manifest is not valid UTF-8: {e}"))
    })?;
    let manifest: VerifyManifest = toml::from_str(manifest_text)?;
    manifest.validate(&canonical_root)?;

    let mut files = BTreeMap::new();
    let mut source_shas = BTreeMap::new();

    for (idx, rel) in manifest.copy_sources.iter().enumerate() {
        let label = format!("copy_sources[{idx}]");
        let (norm, bytes) = acquire_contained_bytes(&canonical_root, rel, &label)?;
        source_shas.insert(norm.clone(), sha256_hex(&bytes));
        files.insert(norm, bytes);
    }

    let (toolchain_norm, toolchain_bytes) =
        acquire_contained_bytes(&canonical_root, &manifest.toolchain_file, "toolchain_file")?;
    source_shas.insert(toolchain_norm.clone(), sha256_hex(&toolchain_bytes));
    files
        .entry(toolchain_norm.clone())
        .or_insert_with(|| toolchain_bytes.clone());

    let expected_index_bytes = if let Some(audit) = &manifest.audit {
        let (idx_norm, idx_bytes) = acquire_contained_bytes(
            &canonical_root,
            &audit.expected_index,
            "audit.expected_index",
        )?;
        source_shas.insert(idx_norm.clone(), sha256_hex(&idx_bytes));
        files
            .entry(idx_norm)
            .or_insert_with(|| idx_bytes.clone());
        Some(idx_bytes)
    } else {
        None
    };

    let (comparator_norm, comparator_axioms) = if let Some(comp) = &manifest.comparator {
        let (cfg_norm, cfg_bytes) =
            acquire_contained_bytes(&canonical_root, &comp.config, "comparator.config")?;
        let axioms = validate_comparator_config_bytes(&cfg_bytes)?;
        if !source_shas.contains_key(&cfg_norm) {
            source_shas.insert(cfg_norm.clone(), sha256_hex(&cfg_bytes));
            files.insert(cfg_norm.clone(), cfg_bytes);
        }
        (Some(cfg_norm), axioms)
    } else {
        (None, Vec::new())
    };

    let manifest_sha256 = sha256_hex(&manifest_bytes);
    Ok((
        manifest,
        Snapshot {
            manifest_rel,
            manifest_sha256,
            toolchain_norm,
            toolchain_bytes,
            expected_index_bytes,
            comparator_norm,
            comparator_axioms,
            files,
            source_shas,
        },
    ))
}

fn materialize_snapshot(
    snapshot: &Snapshot,
    manifest: &VerifyManifest,
    build_root: &Path,
    work_dir: &Path,
) -> Result<()> {
    for (norm, bytes) in &snapshot.files {
        let dest = build_root.join(norm);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bytes)?;
    }
    fs::create_dir_all(work_dir)?;

    // Always materialize the declared toolchain pin at work_dir/lean-toolchain
    // so elan selects it even when toolchain_file has a custom name or location.
    let tc_dest = build_root.join(&snapshot.toolchain_norm);
    if !tc_dest.exists() {
        if let Some(parent) = tc_dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&tc_dest, &snapshot.toolchain_bytes)?;
    }
    let work_tc = work_dir.join("lean-toolchain");
    if work_tc.exists() {
        let existing = fs::read(&work_tc)?;
        if existing != snapshot.toolchain_bytes {
            return Err(VerifyError::InvalidManifest(
                "work_dir/lean-toolchain differs from declared toolchain_file".into(),
            ));
        }
    } else {
        fs::write(&work_tc, &snapshot.toolchain_bytes)?;
    }

    if let Some(comp_norm) = &snapshot.comparator_norm {
        let comp_cfg = build_root.join(comp_norm);
        let comp_dir = comp_cfg.parent().unwrap_or(build_root);
        let comp_tc = comp_dir.join("lean-toolchain");
        if !comp_tc.exists() {
            fs::write(&comp_tc, &snapshot.toolchain_bytes)?;
        }
    }

    if manifest.proof_index_helper == Some(true) {
        fs::write(work_dir.join("ProofIndex.lean"), PROOF_INDEX_LEAN)?;
    }
    Ok(())
}

/// Validate Charon's `.llbc` JSON output before invoking Aeneas.
pub fn check_llbc(path: &Path) -> Result<()> {
    let bytes = fs::read(path).map_err(|e| {
        VerifyError::Llbc(format!("reading Charon output {}: {e}", path.display()))
    })?;
    let crate_json: Value = serde_json::from_slice(&bytes).map_err(|e| {
        VerifyError::Llbc(format!(
            "invalid Charon output {} ({} bytes): {e}. Check free space and TMPDIR",
            path.display(),
            bytes.len()
        ))
    })?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| VerifyError::Llbc("missing LLBC crate name".into()))?;
    if crate_json["has_errors"] != false || crate_json["translated"]["crate_name"] != name {
        return Err(VerifyError::Llbc(format!(
            "Charon did not export an error-free {name:?} crate to {}",
            path.display()
        )));
    }
    Ok(())
}

/// Resolve `LEAN_PATH` for the pinned Aeneas Lean backend, prepending `work_dir`.
pub fn lean_path(data_dir: &Path, work_dir: &Path) -> Result<String> {
    let backend = data_dir.join(DEFAULT_AENEAS_PIN).join("backends/lean");
    if !backend.is_dir() {
        return Err(VerifyError::Toolchain(format!(
            "Aeneas Lean backend directory missing: {}",
            backend.display()
        )));
    }
    let args = vec![
        "env".to_string(),
        "printenv".to_string(),
        "LEAN_PATH".to_string(),
    ];
    let out = require_success(
        run_bounded_command(
            LEAN_PATH_TIMEOUT_SECS,
            Path::new("lake"),
            &args,
            &backend,
            &[],
            MAX_OUTPUT_BYTES,
            "lake env printenv LEAN_PATH",
        )?,
        "lake env printenv LEAN_PATH",
    )?;
    Ok(format!("{}:{}", work_dir.display(), out.stdout.trim()))
}

fn run_rust_extract(
    extract: &RustExtractSpec,
    crate_name: &str,
    work_dir: &Path,
    charon_bin: &Path,
    aeneas_bin: &Path,
    timeout_secs: u64,
) -> Result<Vec<String>> {
    let before = list_lean_files_in_dir(work_dir)?;
    let tmp_str = work_dir.display().to_string();

    let charon_args = vec![
        "rustc".to_string(),
        "--preset=aeneas".to_string(),
        "--sysroot".to_string(),
        "default".to_string(),
        "--".to_string(),
        "--crate-type=lib".to_string(),
        format!("--crate-name={crate_name}"),
        format!("--edition={}", extract.edition),
        extract.entry.display().to_string(),
    ];
    require_success(
        run_bounded_command(
            timeout_secs,
            charon_bin,
            &charon_args,
            work_dir,
            &[("TMPDIR", &tmp_str)],
            MAX_OUTPUT_BYTES,
            "charon",
        )?,
        "charon",
    )?;

    let llbc_path = work_dir.join(format!("{crate_name}.llbc"));
    check_llbc(&llbc_path)?;

    let aeneas_args = vec![
        "-backend".to_string(),
        "lean".to_string(),
        format!("{crate_name}.llbc"),
    ];
    require_success(
        run_bounded_command(
            timeout_secs,
            aeneas_bin,
            &aeneas_args,
            work_dir,
            &[("TMPDIR", &tmp_str)],
            MAX_OUTPUT_BYTES,
            "aeneas",
        )?,
        "aeneas",
    )?;

    let after = list_lean_files_in_dir(work_dir)?;
    Ok(after.difference(&before).cloned().collect())
}

fn list_lean_files_in_dir(dir: &Path) -> Result<BTreeSet<String>> {
    let mut set = BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("lean") {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                set.insert(name.to_string());
            }
        }
    }
    Ok(set)
}

fn run_lean_module(
    module_name: &str,
    emit_olean: bool,
    work_dir: &Path,
    lean_path_val: &str,
    timeout_secs: u64,
    memory_mib: u32,
) -> Result<CmdOutcome> {
    let mut args = vec![
        "-j1".to_string(),
        format!("-M{memory_mib}"),
        "-DwarningAsError=true".to_string(),
    ];
    if emit_olean {
        args.push("-o".to_string());
        args.push(format!("{module_name}.olean"));
    }
    args.push(format!("{module_name}.lean"));
    let tmp_str = work_dir.display().to_string();
    run_bounded_command(
        timeout_secs,
        Path::new("lean"),
        &args,
        work_dir,
        &[("TMPDIR", &tmp_str), ("LEAN_PATH", lean_path_val)],
        MAX_OUTPUT_BYTES,
        &format!("lean {module_name}"),
    )
}

fn normalize_claims(raw_claims: Vec<RawProofClaim>) -> Vec<ClaimRecord> {
    let mut claims = Vec::with_capacity(raw_claims.len());
    for claim in raw_claims {
        let mut sorted_axioms = claim.axioms;
        sorted_axioms.sort();
        let mut sorted_deps = claim.direct_selected_dependencies;
        sorted_deps.sort();
        claims.push(ClaimRecord {
            theorem: claim.theorem,
            statement: claim.statement,
            axioms: sorted_axioms,
            direct_selected_dependencies: sorted_deps,
        });
    }
    claims.sort_by(|a, b| a.theorem.cmp(&b.theorem));
    claims
}

fn parse_expected_index_claims(expected_bytes: &[u8]) -> Result<Vec<ClaimRecord>> {
    let expected_val: Value = serde_json::from_slice(expected_bytes).map_err(|e| {
        VerifyError::AuditFailed(format!("expected_index is not valid JSON: {e}"))
    })?;
    let raw: RawProofIndex = serde_json::from_value(expected_val).map_err(|e| {
        VerifyError::AuditFailed(format!("expected_index schema mismatch: {e}"))
    })?;
    if raw.claims.is_empty() {
        return Err(VerifyError::AuditFailed(
            "expected_index must contain at least one claim".into(),
        ));
    }
    Ok(normalize_claims(raw.claims))
}

fn audit_claims_and_compare(
    audit_stdout: &str,
    audit_spec: &AuditSpec,
    expected_bytes: &[u8],
) -> std::result::Result<AuditResult, AuditError> {
    let checked_val: Value = serde_json::from_str(audit_stdout).map_err(|e| {
        AuditError::Malformed(format!(
            "audit module {:?} did not emit valid JSON: {e}\noutput:\n{audit_stdout}",
            audit_spec.module
        ))
    })?;
    let raw: RawProofIndex = serde_json::from_value(checked_val.clone()).map_err(|e| {
        AuditError::Malformed(format!(
            "audit JSON schema mismatch: {e}\n{checked_val:#}"
        ))
    })?;
    if raw.claims.is_empty() {
        return Err(AuditError::Malformed(format!(
            "audit module {:?} emitted zero claims",
            audit_spec.module
        )));
    }

    let allowed: BTreeSet<&str> = audit_spec
        .allowed_axioms
        .iter()
        .map(String::as_str)
        .collect();
    let mut axioms_union = BTreeSet::new();

    for claim in &raw.claims {
        for ax in &claim.axioms {
            if !STANDARD_AXIOMS.contains(&ax.as_str()) {
                return Err(AuditError::SemanticMismatch(format!(
                    "theorem {:?} uses non-standard axiom {ax:?}",
                    claim.theorem
                )));
            }
            if !allowed.contains(ax.as_str()) {
                return Err(AuditError::SemanticMismatch(format!(
                    "theorem {:?} uses disallowed axiom {ax:?} (allowed: {:?})",
                    claim.theorem, audit_spec.allowed_axioms
                )));
            }
            axioms_union.insert(ax.clone());
        }
    }

    let expected_val: Value = serde_json::from_slice(expected_bytes).map_err(|e| {
        AuditError::Malformed(format!("expected_index is not valid JSON: {e}"))
    })?;
    if checked_val != expected_val {
        return Err(AuditError::SemanticMismatch(format!(
            "audit output differs from expected_index {:?}.\nactual:\n{checked_val:#}\nexpected:\n{expected_val:#}",
            audit_spec.expected_index.display()
        )));
    }

    let claims = normalize_claims(raw.claims);
    Ok(AuditResult {
        lean_version: raw.lean,
        claims,
        axioms_union: axioms_union.into_iter().collect(),
    })
}

fn should_auto_compile_proof_index(manifest: &VerifyManifest) -> bool {
    manifest.proof_index_helper == Some(true)
        && !manifest.lean_modules.iter().any(|m| m.name == "ProofIndex")
}

fn run_lean_and_audit(
    manifest: &VerifyManifest,
    work_dir: &Path,
    lean_path_val: &str,
    opts: &ReplayOptions,
    expected_index_bytes: Option<&[u8]>,
) -> Result<Option<AuditResult>> {
    if should_auto_compile_proof_index(manifest) {
        require_success(
            run_lean_module(
                "ProofIndex",
                true,
                work_dir,
                lean_path_val,
                opts.timeout_secs,
                opts.memory_mib,
            )?,
            "lean ProofIndex",
        )?;
    }
    for module in &manifest.lean_modules {
        require_success(
            run_lean_module(
                &module.name,
                module.emit_olean,
                work_dir,
                lean_path_val,
                opts.timeout_secs,
                opts.memory_mib,
            )?,
            &format!("lean {}", module.name),
        )?;
    }
    if let Some(audit) = &manifest.audit {
        let out = require_success(
            run_lean_module(
                &audit.module,
                false,
                work_dir,
                lean_path_val,
                opts.timeout_secs,
                opts.memory_mib,
            )?,
            &format!("lean {}", audit.module),
        )?;
        let expected = expected_index_bytes.ok_or_else(|| {
            VerifyError::AuditFailed("missing expected_index bytes during replay".into())
        })?;
        let parsed = audit_claims_and_compare(&out.stdout, audit, expected)?;
        return Ok(Some(parsed));
    }
    Ok(None)
}

fn compute_obligation_digest(
    manifest_sha256: &str,
    source_shas: &BTreeMap<String, String>,
    claims: &[ClaimRecord],
    axioms_union: &[String],
    proof_index_helper_sha256: Option<&str>,
    expected_index_sha256: Option<&str>,
    comparator: Option<&ComparatorReport>,
) -> String {
    let payload = serde_json::json!({
        "manifest_sha256": manifest_sha256,
        "source_shas": source_shas,
        "claims": claims,
        "axioms_union": axioms_union,
        "proof_index_helper_sha256": proof_index_helper_sha256,
        "expected_index_sha256": expected_index_sha256,
        "comparator_config": comparator.map(|c| (&c.config, c.paranoid)),
    });
    sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default())
}

fn compute_receipt_sha256(receipt: &VerificationReceipt) -> String {
    let mut copy = receipt.clone();
    copy.receipt_sha256.clear();
    sha256_hex(&serde_json::to_vec(&copy).unwrap_or_default())
}

fn scratch_parent(needs_outside_home: bool) -> PathBuf {
    let home = env::var_os("HOME").map(PathBuf::from);
    if let Some(tmp) = env::var_os("TMPDIR").filter(|s| !s.is_empty()).map(PathBuf::from) {
        if !needs_outside_home
            || home
                .as_ref()
                .is_none_or(|h| !tmp.starts_with(h))
        {
            return tmp;
        }
    }
    if Path::new("/var/tmp").is_dir() {
        PathBuf::from("/var/tmp")
    } else {
        PathBuf::from("/tmp")
    }
}

fn work_dir_for(build_root: &Path, manifest: &VerifyManifest) -> PathBuf {
    match &manifest.work_subdir {
        Some(sub) => build_root.join(sub),
        None => build_root.to_path_buf(),
    }
}

/// Return `true` iff `needle` occurs at exactly one starting position in
/// `haystack`, including overlapping positions (e.g., `"aa"` in `"aaa"` is
/// `false`).
pub(crate) fn has_exact_once(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let Some(first) = haystack.find(needle) else {
        return false;
    };
    let step = haystack[first..].chars().next().map_or(1, char::len_utf8);
    !haystack[first + step..].contains(needle)
}

/// Classify whether a failed Lean invocation inside a negative-control run is
/// a valid proof/typecheck rejection (`Ok(Some(combined_output))`), inconclusive
/// infrastructure failure (`Err`), or unexpected success (`Ok(None)`).
pub(crate) fn classify_negative_lean_outcome(
    neg_name: &str,
    step: &str,
    out: &CmdOutcome,
) -> Result<Option<String>> {
    if out.timed_out || out.killed_by_signal || out.stdout_truncated || out.stderr_truncated {
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!(
                "{step} hit inconclusive infrastructure failure (exit={}, timed_out={}, killed={}, stdout_trunc={}, stderr_trunc={})",
                out.exit_code, out.timed_out, out.killed_by_signal, out.stdout_truncated, out.stderr_truncated
            ),
        });
    }
    if out.success {
        return Ok(None);
    }
    if out.exit_code != 1 {
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!(
                "{step} exited with non-proof status {}:\n{}\n{}",
                out.exit_code, out.stdout, out.stderr
            ),
        });
    }
    Ok(Some(format!("{}\n{}", out.stdout, out.stderr)))
}

fn expected_manifest_input_keys(manifest: &VerifyManifest) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    for src in &manifest.copy_sources {
        keys.insert(validate_rel_path(src, "copy_sources")?);
    }
    keys.insert(validate_rel_path(&manifest.toolchain_file, "toolchain_file")?);
    if let Some(audit) = &manifest.audit {
        keys.insert(validate_rel_path(
            &audit.expected_index,
            "audit.expected_index",
        )?);
    }
    if let Some(comp) = &manifest.comparator {
        keys.insert(validate_rel_path(&comp.config, "comparator.config")?);
    }
    Ok(keys)
}

/// Replay a `verify.toml` manifest inside a fresh disposable scratch directory
/// populated solely from one immutable snapshot of the declared inputs.
pub fn replay_manifest(
    manifest_path: &Path,
    repo_root: &Path,
    opts: &ReplayOptions,
) -> Result<VerificationReceipt> {
    if opts.timeout_secs == 0 {
        return Err(VerifyError::Toolchain(
            "ReplayOptions.timeout_secs must be > 0".into(),
        ));
    }
    if opts.memory_mib == 0 {
        return Err(VerifyError::Toolchain(
            "ReplayOptions.memory_mib must be > 0".into(),
        ));
    }

    let (manifest, snapshot) = capture_snapshot(manifest_path, repo_root)?;
    let data_dir = resolve_data_dir(opts.data_dir.as_deref())?;

    let (charon_bin, aeneas_bin, charon_version, aeneas_version) = if manifest.rust_extract.is_some()
    {
        let cb = require_pinned_binary(&data_dir, "charon")?;
        let ab = require_pinned_binary(&data_dir, "aeneas")?;
        let cv = probe_tool(&cb, &["version"], None).version;
        let av = probe_tool(&ab, &["-version"], None).version;
        (Some(cb), Some(ab), cv, av)
    } else {
        (None, None, None, None)
    };

    let pinned_toolchain_file = String::from_utf8_lossy(&snapshot.toolchain_bytes)
        .trim()
        .to_string();
    let expected_lean_ver = expected_lean_version(&pinned_toolchain_file);

    let proof_index_helper_sha256 = if manifest.proof_index_helper == Some(true) {
        Some(sha256_hex(PROOF_INDEX_LEAN.as_bytes()))
    } else {
        None
    };
    let expected_index_sha256 = snapshot
        .expected_index_bytes
        .as_deref()
        .map(sha256_hex);

    let parent = scratch_parent(manifest.comparator.is_some());
    let build = tempfile::Builder::new()
        .prefix("brain-verify-")
        .tempdir_in(&parent)?;
    let work_dir = work_dir_for(build.path(), &manifest);
    materialize_snapshot(&snapshot, &manifest, build.path(), &work_dir)?;

    // Probe Lean inside the materialized scratch work_dir so elan resolution
    // matches the exact toolchain used for replay.
    let lean_probe = probe_tool(Path::new("lean"), &["--version"], Some(&work_dir));
    if !lean_probe.present || lean_probe.version.is_none() {
        return Err(VerifyError::Toolchain(format!(
            "lean --version failed inside scratch work_dir: {:?}",
            lean_probe.error
        )));
    }
    let effective_lean_version = parse_lean_version_output(lean_probe.version.as_deref().unwrap())
        .ok_or_else(|| {
            VerifyError::Toolchain(format!(
                "cannot parse Lean version from {:?}",
                lean_probe.version
            ))
        })?;
    if let Some(ref want) = expected_lean_ver {
        if &effective_lean_version != want {
            return Err(VerifyError::Toolchain(format!(
                "effective Lean version {effective_lean_version:?} does not match pinned toolchain_file {pinned_toolchain_file:?} (expected {want:?})"
            )));
        }
    }

    let lp = lean_path(&data_dir, &work_dir)?;
    let generated_lean_files = if let Some(extract) = &manifest.rust_extract {
        let crate_name = manifest
            .effective_crate_name()
            .ok_or_else(|| VerifyError::InvalidManifest("missing crate_name".into()))?;
        run_rust_extract(
            extract,
            &crate_name,
            &work_dir,
            charon_bin.as_deref().unwrap(),
            aeneas_bin.as_deref().unwrap(),
            opts.timeout_secs,
        )?
    } else {
        Vec::new()
    };

    let audit_result = run_lean_and_audit(
        &manifest,
        &work_dir,
        &lp,
        opts,
        snapshot.expected_index_bytes.as_deref(),
    )?;
    let (audit_lean_ver, claims, mut axioms_union) = match audit_result {
        Some(res) => {
            if let Some(ref want) = expected_lean_ver {
                if &res.lean_version != want {
                    return Err(VerifyError::Toolchain(format!(
                        "audit reported Lean version {:?}, expected pinned {:?}",
                        res.lean_version, want
                    )));
                }
            }
            (Some(res.lean_version), res.claims, res.axioms_union)
        }
        None => (None, Vec::new(), Vec::new()),
    };

    if !snapshot.comparator_axioms.is_empty() {
        let mut merged: BTreeSet<String> = axioms_union.into_iter().collect();
        for ax in &snapshot.comparator_axioms {
            merged.insert(ax.clone());
        }
        axioms_union = merged.into_iter().collect();
    }

    let comparator_report = if let (Some(comp), Some(comp_norm)) =
        (&manifest.comparator, &snapshot.comparator_norm)
    {
        let scratch_cfg = build.path().join(comp_norm);
        let comp_cwd = scratch_cfg.parent().unwrap_or(build.path());
        let mut args = vec!["comparator".to_string()];
        if comp.paranoid {
            args.push("--paranoid".to_string());
        }
        args.push(format!("--config={}", scratch_cfg.display()));
        let tmp_str = comp_cwd.display().to_string();
        let out = run_bounded_command(
            opts.timeout_secs,
            Path::new("lake"),
            &args,
            comp_cwd,
            &[("TMPDIR", &tmp_str), ("LEAN_PATH", &lp)],
            MAX_OUTPUT_BYTES,
            "lake comparator",
        )?;
        let out = require_success(out, "lake comparator")?;
        Some(ComparatorReport {
            config: comp_norm.clone(),
            paranoid: comp.paranoid,
            exit_code: out.exit_code,
            stdout: out.stdout,
            stderr: out.stderr,
        })
    } else {
        None
    };

    let negatives_declared = manifest.negatives.len();
    let mut negatives_checked = 0usize;
    let mut negatives_passed = 0usize;
    if opts.run_negatives {
        for neg in &manifest.negatives {
            negatives_checked += 1;
            let mut_build = tempfile::Builder::new()
                .prefix("brain-verify-neg-")
                .tempdir_in(&parent)?;
            let mut_work = work_dir_for(mut_build.path(), &manifest);
            materialize_snapshot(&snapshot, &manifest, mut_build.path(), &mut_work)?;

            let target = mut_build.path().join(&neg.file);
            let content = fs::read_to_string(&target).map_err(|e| VerifyError::NegativeMismatch {
                name: neg.name.clone(),
                detail: format!("cannot read {:?}: {e}", neg.file),
            })?;
            if !has_exact_once(&content, &neg.find) {
                return Err(VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: format!(
                        "expected pattern {:?} to occur at exactly one position (including overlaps) in {:?}",
                        neg.find, neg.file
                    ),
                });
            }
            let mutated = content.replacen(&neg.find, &neg.replace, 1);
            fs::write(&target, mutated)?;

            let is_rs = neg
                .file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"));
            if is_rs {
                let extract = manifest
                    .rust_extract
                    .as_ref()
                    .ok_or_else(|| VerifyError::NegativeMismatch {
                        name: neg.name.clone(),
                        detail: "Rust mutant requires rust_extract".into(),
                    })?;
                let crate_name = manifest.effective_crate_name().ok_or_else(|| {
                    VerifyError::NegativeMismatch {
                        name: neg.name.clone(),
                        detail: "missing crate_name".into(),
                    }
                })?;
                if let Err(err) = run_rust_extract(
                    extract,
                    &crate_name,
                    &mut_work,
                    charon_bin.as_deref().unwrap(),
                    aeneas_bin.as_deref().unwrap(),
                    opts.timeout_secs,
                ) {
                    return Err(VerifyError::NegativeMismatch {
                        name: neg.name.clone(),
                        detail: format!(
                            "extraction failed before Lean could reject the mutant: {err}"
                        ),
                    });
                }
            } else {
                for gen_file in &generated_lean_files {
                    fs::copy(work_dir.join(gen_file), mut_work.join(gen_file))?;
                }
            }

            let mut_lp = lean_path(&data_dir, &mut_work)?;
            let mut caught_output: Option<String> = None;

            // Unchanged ProofIndex helper compilation failure is always an
            // infrastructure failure, never a valid negative-control rejection.
            if should_auto_compile_proof_index(&manifest) {
                let out = run_lean_module(
                    "ProofIndex",
                    true,
                    &mut_work,
                    &mut_lp,
                    opts.timeout_secs,
                    opts.memory_mib,
                )?;
                require_success(out, "mutant ProofIndex helper").map_err(|e| {
                    VerifyError::NegativeMismatch {
                        name: neg.name.clone(),
                        detail: format!("unchanged ProofIndex helper failed: {e}"),
                    }
                })?;
            }

            for module in &manifest.lean_modules {
                let out = run_lean_module(
                    &module.name,
                    module.emit_olean,
                    &mut_work,
                    &mut_lp,
                    opts.timeout_secs,
                    opts.memory_mib,
                )?;
                if let Some(output) =
                    classify_negative_lean_outcome(&neg.name, &format!("lean {}", module.name), &out)?
                {
                    caught_output = Some(output);
                    break;
                }
            }

            if caught_output.is_none() {
                if let Some(audit) = &manifest.audit {
                    let out = run_lean_module(
                        &audit.module,
                        false,
                        &mut_work,
                        &mut_lp,
                        opts.timeout_secs,
                        opts.memory_mib,
                    )?;
                    if let Some(output) = classify_negative_lean_outcome(
                        &neg.name,
                        &format!("lean {}", audit.module),
                        &out,
                    )? {
                        caught_output = Some(output);
                    } else if let Some(expected) = snapshot.expected_index_bytes.as_deref() {
                        match audit_claims_and_compare(&out.stdout, audit, expected) {
                            Ok(_) => {}
                            Err(AuditError::Malformed(msg)) => {
                                return Err(VerifyError::NegativeMismatch {
                                    name: neg.name.clone(),
                                    detail: format!(
                                        "inconclusive malformed audit output during mutant check: {msg}"
                                    ),
                                });
                            }
                            Err(AuditError::SemanticMismatch(msg)) => {
                                caught_output =
                                    Some(format!("{}\n{}\n{msg}", out.stdout, out.stderr));
                            }
                        }
                    }
                }
            }

            match caught_output {
                Some(output) => {
                    if let Some(expected_sub) = &neg.expect_substring {
                        if !output.contains(expected_sub) {
                            return Err(VerifyError::NegativeMismatch {
                                name: neg.name.clone(),
                                detail: format!(
                                    "mutant failed as expected, but output omitted {expected_sub:?}:\n{output}"
                                ),
                            });
                        }
                    }
                    negatives_passed += 1;
                }
                None => {
                    return Err(VerifyError::NegativeSurvived {
                        name: neg.name.clone(),
                        file: neg.file.display().to_string(),
                    });
                }
            }
        }
    }

    let lean_version = audit_lean_ver.unwrap_or(effective_lean_version);
    let has_proof_evidence = (manifest.audit.is_some() && !claims.is_empty())
        || comparator_report
            .as_ref()
            .is_some_and(|c| c.exit_code == 0);
    let verdict = if has_proof_evidence {
        "proved"
    } else if !manifest.lean_modules.is_empty() {
        "typechecked"
    } else {
        "extracted"
    };

    let obligation_digest = compute_obligation_digest(
        &snapshot.manifest_sha256,
        &snapshot.source_shas,
        &claims,
        &axioms_union,
        proof_index_helper_sha256.as_deref(),
        expected_index_sha256.as_deref(),
        comparator_report.as_ref(),
    );

    let mut receipt = VerificationReceipt {
        schema: PROOF_RECEIPT_SCHEMA.to_string(),
        manifest_path: snapshot.manifest_rel,
        manifest_sha256: snapshot.manifest_sha256,
        source_shas: snapshot.source_shas,
        toolchain: ToolchainReceipt {
            pinned_toolchain_file,
            lean_version,
            charon_version,
            aeneas_version,
            aeneas_pin: DEFAULT_AENEAS_PIN.to_string(),
        },
        proof_index_helper_sha256,
        expected_index_sha256,
        obligation_digest,
        claims,
        axioms_union,
        negatives_declared,
        negatives_checked,
        negatives_passed,
        comparator: comparator_report,
        verdict: verdict.to_string(),
        receipt_sha256: String::new(),
    };
    receipt.receipt_sha256 = compute_receipt_sha256(&receipt);
    Ok(receipt)
}

/// Verify a [`VerificationReceipt`] against the live files under `repo_root`,
/// cross-checking complete manifest input coverage and delegating the final
/// boolean decision to [`check_receipt_freshness`].
pub fn check_receipt_freshness_on_disk(
    receipt: &VerificationReceipt,
    repo_root: &Path,
) -> Result<FreshnessReport> {
    let mut drifted_files = Vec::new();
    let mut missing_files = Vec::new();

    let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
        VerifyError::PathViolation(format!(
            "receipt: cannot canonicalize repo_root {}: {e}",
            repo_root.display()
        ))
    })?;

    let _ = validate_rel_path(Path::new(&receipt.manifest_path), "receipt.manifest_path")?;
    let mut disk_manifest: Option<VerifyManifest> = None;
    let manifest_matches =
        match acquire_contained_bytes(&canonical_root, Path::new(&receipt.manifest_path), "receipt.manifest_path") {
            Ok((_, bytes)) => {
                if sha256_hex(&bytes) == receipt.manifest_sha256 {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        disk_manifest = VerifyManifest::parse_and_validate(text, &canonical_root).ok();
                    }
                    true
                } else {
                    drifted_files.push(receipt.manifest_path.clone());
                    false
                }
            }
            Err(VerifyError::Io(e)) if e.kind() == ErrorKind::NotFound => {
                missing_files.push(receipt.manifest_path.clone());
                false
            }
            Err(e) => return Err(e),
        };

    // Track live disk bytes for expected_index reconciliation when present.
    let mut live_bytes_by_path: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (rel_path, expected_sha) in &receipt.source_shas {
        match acquire_contained_bytes(&canonical_root, Path::new(rel_path), "receipt.source_shas") {
            Ok((norm, bytes)) => {
                if sha256_hex(&bytes) != *expected_sha {
                    drifted_files.push(rel_path.clone());
                } else {
                    live_bytes_by_path.insert(norm, bytes);
                }
            }
            Err(VerifyError::Io(e)) if e.kind() == ErrorKind::NotFound => {
                missing_files.push(rel_path.clone());
            }
            Err(e) => return Err(e),
        }
    }

    // Require exact input key coverage against the matching disk manifest.
    let mut coverage_ok = true;
    let mut bindings_ok = true;
    if let Some(ref m) = disk_manifest {
        match expected_manifest_input_keys(m) {
            Ok(expected_keys) => {
                let receipt_keys: BTreeSet<String> = receipt.source_shas.keys().cloned().collect();
                for missing_key in expected_keys.difference(&receipt_keys) {
                    missing_files.push(missing_key.clone());
                    coverage_ok = false;
                }
                for extra_key in receipt_keys.difference(&expected_keys) {
                    drifted_files.push(extra_key.clone());
                    coverage_ok = false;
                }
            }
            Err(_) => {
                coverage_ok = false;
            }
        }

        // Reconcile proof_index_helper binding.
        let want_helper_sha = if m.proof_index_helper == Some(true) {
            Some(sha256_hex(PROOF_INDEX_LEAN.as_bytes()))
        } else {
            None
        };
        if receipt.proof_index_helper_sha256 != want_helper_sha {
            bindings_ok = false;
        }

        // Reconcile expected_index and claims binding.
        match &m.audit {
            Some(audit) => match validate_rel_path(&audit.expected_index, "audit.expected_index") {
                Ok(idx_norm) => {
                    let want_idx_sha = receipt.source_shas.get(&idx_norm).cloned();
                    if receipt.expected_index_sha256 != want_idx_sha || want_idx_sha.is_none() {
                        bindings_ok = false;
                    } else if let Some(idx_bytes) = live_bytes_by_path.get(&idx_norm) {
                        match parse_expected_index_claims(idx_bytes) {
                            Ok(expected_claims) => {
                                if receipt.claims != expected_claims {
                                    bindings_ok = false;
                                }
                            }
                            Err(_) => bindings_ok = false,
                        }
                    } else {
                        bindings_ok = false;
                    }
                }
                Err(_) => bindings_ok = false,
            },
            None => {
                if receipt.expected_index_sha256.is_some() || !receipt.claims.is_empty() {
                    bindings_ok = false;
                }
            }
        }

        // Reconcile comparator binding.
        match &m.comparator {
            Some(comp) => match validate_rel_path(&comp.config, "comparator.config") {
                Ok(cfg_norm) => {
                    let axioms_ok = live_bytes_by_path
                        .get(&cfg_norm)
                        .is_some_and(|bytes| validate_comparator_config_bytes(bytes).is_ok());
                    let comp_ok = axioms_ok
                        && receipt.comparator.as_ref().is_some_and(|rep| {
                            rep.config == cfg_norm
                                && rep.paranoid == comp.paranoid
                                && rep.exit_code == 0
                        });
                    if !comp_ok {
                        bindings_ok = false;
                    }
                }
                Err(_) => bindings_ok = false,
            },
            None => {
                if receipt.comparator.is_some() {
                    bindings_ok = false;
                }
            }
        }
    }

    let expected_obligation = compute_obligation_digest(
        &receipt.manifest_sha256,
        &receipt.source_shas,
        &receipt.claims,
        &receipt.axioms_union,
        receipt.proof_index_helper_sha256.as_deref(),
        receipt.expected_index_sha256.as_deref(),
        receipt.comparator.as_ref(),
    );
    let expected_receipt_sha = compute_receipt_sha256(receipt);
    let manifest_parsed_if_matched = !manifest_matches || disk_manifest.is_some();
    let obligation_matches = receipt.schema == PROOF_RECEIPT_SCHEMA
        && manifest_parsed_if_matched
        && bindings_ok
        && receipt.obligation_digest == expected_obligation
        && receipt.receipt_sha256 == expected_receipt_sha;

    let has_proof_evidence = !receipt.claims.is_empty()
        || receipt
            .comparator
            .as_ref()
            .is_some_and(|c| c.exit_code == 0);
    let verdict_proved = receipt.verdict == "proved" && has_proof_evidence;
    let manifest_allowed: Option<BTreeSet<&str>> = disk_manifest
        .as_ref()
        .and_then(|m| m.audit.as_ref())
        .map(|a| a.allowed_axioms.iter().map(String::as_str).collect());
    let axiom_ok = |ax: &str| {
        STANDARD_AXIOMS.contains(&ax)
            && manifest_allowed
                .as_ref()
                .is_none_or(|allowed| allowed.contains(ax))
    };
    let standard_axioms_only = receipt.axioms_union.iter().all(|ax| axiom_ok(ax))
        && receipt
            .claims
            .iter()
            .all(|c| c.axioms.iter().all(|ax| axiom_ok(ax)));
    let negatives_match_disk = disk_manifest
        .as_ref()
        .is_none_or(|m| receipt.negatives_declared == m.negatives.len());
    let negatives_passed = negatives_match_disk
        && receipt.negatives_checked == receipt.negatives_declared
        && receipt.negatives_passed == receipt.negatives_declared;
    let all_inputs_match =
        manifest_matches && coverage_ok && drifted_files.is_empty() && missing_files.is_empty();
    let input_count = u32::try_from(receipt.source_shas.len()).unwrap_or(u32::MAX);

    let fresh = check_receipt_freshness(
        input_count,
        verdict_proved,
        standard_axioms_only,
        negatives_passed,
        obligation_matches,
        all_inputs_match,
    )
    .map_err(|code| {
        VerifyError::InvalidReceipt(format!(
            "freshness kernel rejected receipt with error code {code}"
        ))
    })?;

    Ok(FreshnessReport {
        fresh,
        input_count,
        manifest_matches,
        verdict_proved,
        standard_axioms_only,
        negatives_passed,
        obligation_matches,
        all_inputs_match,
        drifted_files,
        missing_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_once_handles_overlaps_and_utf8() {
        assert!(!has_exact_once("aaa", "aa"));
        assert!(has_exact_once("aba", "ab"));
        assert!(!has_exact_once("abc", "z"));
        assert!(!has_exact_once("ααα", "αα"));
        assert!(has_exact_once("αβα", "αβ"));
        assert!(!has_exact_once("abc", ""));
    }

    #[test]
    fn lean_version_helpers_parse_expected_formats() {
        assert_eq!(
            expected_lean_version("leanprover/lean4:v4.36.0\n").as_deref(),
            Some("4.36.0")
        );
        assert_eq!(
            expected_lean_version("4.36.0-rc1").as_deref(),
            Some("4.36.0-rc1")
        );
        assert_eq!(
            parse_lean_version_output("Lean (version 4.36.0, x86_64-unknown-linux-gnu, commit abc)")
                .as_deref(),
            Some("4.36.0")
        );
    }

    #[test]
    fn classify_negative_separates_proof_failure_from_infra_failure() {
        let ok = CmdOutcome {
            success: true,
            exit_code: 0,
            timed_out: false,
            killed_by_signal: false,
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        assert!(classify_negative_lean_outcome("m", "lean M", &ok)
            .unwrap()
            .is_none());

        let proof_err = CmdOutcome {
            success: false,
            exit_code: 1,
            timed_out: false,
            killed_by_signal: false,
            stdout: "error: unsolved goals".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        assert!(classify_negative_lean_outcome("m", "lean M", &proof_err)
            .unwrap()
            .is_some());

        let timed_out = CmdOutcome {
            success: false,
            exit_code: 124,
            timed_out: true,
            killed_by_signal: false,
            stdout: String::new(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
        };
        assert!(classify_negative_lean_outcome("m", "lean M", &timed_out).is_err());

        let truncated = CmdOutcome {
            success: false,
            exit_code: 1,
            timed_out: false,
            killed_by_signal: false,
            stdout: "x".into(),
            stderr: String::new(),
            stdout_truncated: true,
            stderr_truncated: false,
        };
        assert!(classify_negative_lean_outcome("m", "lean M", &truncated).is_err());
    }

    #[test]
    fn bounded_command_kills_term_ignoring_child_and_caps_output() {
        let dir = tempfile::tempdir().unwrap();
        let t0 = Instant::now();
        let term_res = run_bounded_command(
            1,
            Path::new("sh"),
            &[
                "-c".to_string(),
                "trap '' TERM; sleep 10".to_string(),
            ],
            dir.path(),
            &[],
            1024,
            "term-ignore",
        )
        .unwrap();
        assert!(term_res.timed_out);
        assert!(
            t0.elapsed() < Duration::from_secs(4),
            "TERM-ignoring process took {:?}",
            t0.elapsed()
        );

        // Early leader exit leaving a TERM-ignoring pipe-holding grandchild must also be killed.
        let t1 = Instant::now();
        let orphan_res = run_bounded_command(
            1,
            Path::new("sh"),
            &[
                "-c".to_string(),
                "(trap '' TERM; sleep 10) &".to_string(),
            ],
            dir.path(),
            &[],
            1024,
            "orphan-grandchild",
        )
        .unwrap();
        assert!(orphan_res.timed_out);
        assert!(
            t1.elapsed() < Duration::from_secs(4),
            "orphan pipe-holding grandchild took {:?}",
            t1.elapsed()
        );

        let flood_res = run_bounded_command(
            5,
            Path::new("sh"),
            &[
                "-c".to_string(),
                "head -c 50000 /dev/zero | tr '\\0' 'a'".to_string(),
            ],
            dir.path(),
            &[],
            256,
            "output-cap",
        )
        .unwrap();
        assert!(flood_res.success);
        assert!(flood_res.stdout_truncated);
        assert_eq!(flood_res.stdout.len(), 256);
    }

    #[test]
    fn snapshot_materializes_captured_bytes_after_disk_edit() {
        let repo = tempfile::tempdir().unwrap();
        fs::write(repo.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
        fs::write(repo.path().join("k.rs"), "pub fn k() -> u32 { 1 }\n").unwrap();
        fs::write(
            repo.path().join("verify.toml"),
            "schema = \"brain-verify/manifest@1\"\nname = \"snap\"\ncopy_sources = [\"k.rs\"]\n[rust_extract]\nentry = \"k.rs\"\n",
        )
        .unwrap();
        let (manifest, snap) = capture_snapshot(&repo.path().join("verify.toml"), repo.path()).unwrap();
        // Edit file on disk AFTER snapshot capture.
        fs::write(repo.path().join("k.rs"), "pub fn k() -> u32 { 999 }\n").unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let work = work_dir_for(scratch.path(), &manifest);
        materialize_snapshot(&snap, &manifest, scratch.path(), &work).unwrap();
        assert_eq!(
            fs::read_to_string(scratch.path().join("k.rs")).unwrap(),
            "pub fn k() -> u32 { 1 }\n"
        );
    }

    #[test]
    fn malformed_audit_does_not_pass_as_semantic_mismatch() {
        let spec = AuditSpec {
            module: "Audit".into(),
            expected_index: PathBuf::from("index.json"),
            allowed_axioms: STANDARD_AXIOMS.iter().map(|s| (*s).to_string()).collect(),
        };
        let exp = br#"{"lean":"4.36.0","claims":[{"theorem":"t","statement":"True","axioms":[],"directSelectedDependencies":[]}]}"#;
        assert!(matches!(
            audit_claims_and_compare("not json", &spec, exp),
            Err(AuditError::Malformed(_))
        ));
        assert!(matches!(
            audit_claims_and_compare(r#"{"lean":"4.36.0","claims":[]}"#, &spec, exp),
            Err(AuditError::Malformed(_))
        ));
        let diff = r#"{"lean":"4.36.0","claims":[{"theorem":"t","statement":"False","axioms":[],"directSelectedDependencies":[]}]}"#;
        assert!(matches!(
            audit_claims_and_compare(diff, &spec, exp),
            Err(AuditError::SemanticMismatch(_))
        ));
    }
}
