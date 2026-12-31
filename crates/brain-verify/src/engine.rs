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

use crate::classify_kernel as policy;
use crate::error::{Result, VerifyError};
use crate::exec_boundary::{
    build_sanitized_env, read_bounded_file, validate_trusted_repo_root, MAX_ARTIFACT_BYTES,
    MAX_SOURCE_INPUT_BYTES,
};
use crate::freshness_kernel::check_receipt_freshness;
use crate::manifest::{
    is_forbidden_artifact_path, validate_comparator_config_bytes, validate_rel_path, AuditSpec,
    RustExtractSpec, VerifyManifest, PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};
use crate::prove_rs_config::ProveRsConfig;

mod diagnostics;
mod impact;
mod imports;
mod local;
mod memo;
mod partition;
mod proofs;
mod workers;
pub use local::{LocalReplay, ModuleTiming, ReplayProfile};
pub use workers::ReplayWorkers;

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
    /// Compile eligible Aeneas output as replay-local generated modules.
    pub partition_generated: bool,
    /// Allow private copies of audited, unchanged handwritten prerequisites.
    pub reuse_proofs: bool,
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
            partition_generated: true,
            reuse_proofs: true,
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

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VerifiedObligation {
    pub id: String,
    pub obligation_kind: crate::manifest::ObligationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub totality_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_pred_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effective_features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_source_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impl_digest: Option<String>,
    pub expected_prop_module: String,
    pub expected_prop_name: String,
    pub expected_prop_sha256: String,
    pub submitted_theorem: String,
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
/// Trust model:
/// - `receipt_sha256` is an unkeyed integrity digest detecting accidental
///   corruption or inconsistent edits; it does not authenticate an untrusted
///   producer.
/// - `ProofIndex` audit runs an engine-controlled driver over the compiled
///   trusted Lean environment; for untrusted proof submissions, require a
///   reviewer-controlled `lake comparator --paranoid` run.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extraction_snapshot_sha256: Option<String>,
    #[serde(default)]
    pub verified_obligations: Vec<VerifiedObligation>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CmdOutcome {
    pub success: bool,
    pub exit_code: i32,
    pub timed_out: bool,
    pub killed_by_signal: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub pipes_open: bool,
}

struct Snapshot {
    manifest_rel: String,
    manifest_sha256: String,
    copy_sources: BTreeSet<String>,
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
    /// A well-formed audit that the reviewed expectations reject. `records`
    /// are the rejection diagnostics, naming only what is wrong. `detail`
    /// is the full account for troubleshooting.
    SemanticMismatch {
        records: Vec<String>,
        detail: String,
    },
}

impl From<AuditError> for VerifyError {
    fn from(err: AuditError) -> Self {
        match err {
            AuditError::Malformed(msg) | AuditError::SemanticMismatch { detail: msg, .. } => {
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

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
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
    let sanitized = build_sanitized_env(envs);
    let env_refs: Vec<(&str, &str)> = sanitized
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    run_bounded_command_inner(
        timeout_secs,
        program,
        args,
        cwd,
        &env_refs,
        max_output_bytes,
        step,
    )
}

pub(crate) fn run_bounded_command_clean_env(
    timeout_secs: u64,
    program: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(&str, &str)],
    max_output_bytes: usize,
    step: &str,
) -> Result<CmdOutcome> {
    run_bounded_command_inner(
        timeout_secs,
        program,
        args,
        cwd,
        envs,
        max_output_bytes,
        step,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_bounded_command_inner(
    timeout_secs: u64,
    program: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(&str, &str)],
    max_output_bytes: usize,
    step: &str,
) -> Result<CmdOutcome> {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(timeout_secs))
        .ok_or_else(|| {
            VerifyError::Toolchain(format!(
                "{step}: timeout_secs={timeout_secs} exceeds representable Instant deadline"
            ))
        })?;

    let mut cmd = Command::new(program);
    cmd.env_clear();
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
    // Every spawn failure carries step, program, and working directory —
    // including NotFound (vanished binary, relative hit, missing script
    // interpreter), which must never surface as a context-free I/O error.
    // Status probes still report absence through their generic error arm.
    let mut child = cmd.spawn().map_err(|e| VerifyError::CommandFailed {
        step: step.to_string(),
        detail: format!(
            "failed to spawn {} in {}: {e}",
            program.display(),
            cwd.display()
        ),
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

    // Wait only up to KILL_GRACE_MS after termination for pipe EOF so a
    // detached setsid descendant holding a pipe cannot block indefinitely.
    let eof_deadline = Instant::now() + Duration::from_millis(KILL_GRACE_MS);
    while out_res.is_none() || err_res.is_none() {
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
        if Instant::now() >= eof_deadline {
            break;
        }
        thread::sleep(Duration::from_millis(POLL_INTERVAL_MS));
    }

    let pipes_open = out_res.is_none() || err_res.is_none();
    if out_res.is_some() {
        let _ = out_handle.join();
    } else {
        drop(out_handle);
    }
    if err_res.is_some() {
        let _ = err_handle.join();
    } else {
        drop(err_handle);
    }
    let (stdout_bytes, stdout_truncated) = out_res.unwrap_or_default();
    let (stderr_bytes, stderr_truncated) = err_res.unwrap_or_default();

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
        success: status.success() && !timed_out && !pipes_open,
        exit_code,
        timed_out: timed_out || pipes_open,
        killed_by_signal,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        stdout_truncated,
        stderr_truncated,
        pipes_open,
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

/// Pure search core for [`resolve_toolchain_bin`]: prefer `path_var` entries,
/// otherwise check `$HOME/.elan/bin`, `$HOME/.local/bin`, and
/// `$HOME/.cargo/bin`. Returns the hit plus every directory searched, so
/// missing-backend diagnostics can name where the binary was looked for.
/// Takes `path_var`/`home`/`cwd` explicitly so tests never mutate process
/// env or the process working directory.
///
/// Hits resolve to stable absolute paths: children spawn in scratch/backend
/// working directories, so a relative `PATH` entry (resolved against `cwd`,
/// production: the caller's directory) would otherwise fail at spawn. Only
/// the containing directory is canonicalized; the invoked basename is
/// preserved, because multicall proxies (elan-style `argv[0]` dispatch)
/// change behavior when the final component is dereferenced. A hit that
/// vanishes mid-resolution is skipped like a miss.
fn search_toolchain_bin(
    name: &str,
    path_var: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
    cwd: &Path,
) -> (Option<PathBuf>, Vec<String>) {
    let probe = |dir: PathBuf| -> Option<PathBuf> {
        let base = if dir.is_absolute() {
            dir
        } else {
            cwd.join(dir)
        };
        // Canonicalize the directory only: resolving the final component
        // would dereference a proxy symlink into a foreign directory and
        // lose the invoked basename.
        let canon_dir = std::fs::canonicalize(&base).ok()?;
        let hit = canon_dir.join(name);
        hit.is_file().then_some(hit)
    };
    let mut searched = Vec::new();
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var) {
            searched.push(dir.display().to_string());
            if let Some(hit) = probe(dir) {
                return (Some(hit), searched);
            }
        }
    }
    if let Some(home) = home {
        for rel in [".elan/bin", ".local/bin", ".cargo/bin"] {
            let dir = home.join(rel);
            searched.push(dir.display().to_string());
            if let Some(hit) = probe(dir) {
                return (Some(hit), searched);
            }
        }
    }
    (None, searched)
}

/// Resolve a standard toolchain binary (`lean`, `lake`, `charon`, `aeneas`):
/// prefer `PATH` when present, otherwise check `$HOME/.elan/bin`, `$HOME/.local/bin`,
/// and `$HOME/.cargo/bin` so minimal `systemd --user` environments still work.
/// Falls back to the bare name for status probes, which must tolerate absence;
/// replay paths must use [`resolve_toolchain_bin_checked`] instead so a
/// missing backend fails with step context rather than a bare spawn `ENOENT`.
fn resolve_toolchain_bin(name: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let (hit, _) = search_toolchain_bin(
        name,
        std::env::var_os("PATH").as_deref(),
        home.as_deref(),
        Path::new("."),
    );
    hit.unwrap_or_else(|| PathBuf::from(name))
}

/// Missing-backend diagnostic: names the binary, the replay step that needs
/// it, and every directory searched, so a bare spawn `ENOENT` can never
/// surface without context.
fn missing_backend_error(name: &str, step: &str, searched: &[String]) -> VerifyError {
    VerifyError::Toolchain(format!(
        "missing backend binary `{name}` for replay step `{step}`: searched {} (provision the pinned toolchain instead of relying on PATH fallback)",
        if searched.is_empty() {
            "no directories (PATH and HOME are both unset)".to_string()
        } else {
            searched.join(", ")
        }
    ))
}

/// Resolve a toolchain binary for a replay step, failing closed with the
/// step name, binary name, and every searched directory when absent.
fn resolve_toolchain_bin_checked(name: &str, step: &str) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let (hit, searched) = search_toolchain_bin(
        name,
        std::env::var_os("PATH").as_deref(),
        home.as_deref(),
        Path::new("."),
    );
    hit.ok_or_else(|| missing_backend_error(name, step, &searched))
}

/// Inspect local `lean`, `lake`, `charon`, `aeneas`, and backend availability
/// without failing when any tool is absent.
pub fn toolchain_status(data_dir: Option<&Path>) -> ToolchainStatus {
    let default_dir = default_data_dir();
    let effective_dir = data_dir.or(default_dir.as_deref());
    let charon_bin = resolve_tool_binary_for_probe(effective_dir, "charon", "charon");
    let aeneas_bin = resolve_tool_binary_for_probe(effective_dir, "aeneas", "aeneas");
    let lean_bin = resolve_toolchain_bin("lean");
    let lake_bin = resolve_toolchain_bin("lake");
    let backend_exists = effective_dir
        .is_some_and(|d| d.join(DEFAULT_AENEAS_PIN).join("backends/lean").is_dir());

    ToolchainStatus {
        pin: DEFAULT_AENEAS_PIN.to_string(),
        data_dir: effective_dir.map(|d| d.display().to_string()),
        lean: probe_tool(&lean_bin, &["--version"], None),
        lake: probe_tool(&lake_bin, &["--version"], None),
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

    if meta.len() > MAX_SOURCE_INPUT_BYTES as u64 {
        return Err(VerifyError::PathViolation(format!(
            "{label}: file {norm:?} size {} exceeds limit {} bytes",
            meta.len(),
            MAX_SOURCE_INPUT_BYTES
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_SOURCE_INPUT_BYTES as u64) as usize);
    let mut limited = file
        .by_ref()
        .take((MAX_SOURCE_INPUT_BYTES as u64).saturating_add(1));
    limited.read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SOURCE_INPUT_BYTES {
        return Err(VerifyError::PathViolation(format!(
            "{label}: file {norm:?} exceeded limit {} bytes while reading",
            MAX_SOURCE_INPUT_BYTES
        )));
    }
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

/// Kernel-bypass tokens invisible to `#print axioms` auditing: a source-local
/// `set_option debug.skipKernelTC` (or an unchecked-declaration API call)
/// still reports a clean axiom bill, so captured code inputs are scanned
/// textually before the replay build runs (defense in depth).
const KERNEL_BYPASS_TOKENS: [&[u8]; 2] = [b"skipKernelTC", b"addDeclWithoutChecking"];

/// Scans every `copy_sources` entry ending in `.lean`/`.toml` for
/// kernel-bypass tokens; rejects the snapshot on the first hit.
/// Non-code inputs (notes, manifests, receipts) are out of scope by design:
/// they are never elaborated.
pub fn check_kernel_integrity(
    files: &BTreeMap<String, Vec<u8>>,
    copy_sources: &BTreeSet<String>,
) -> Result<()> {
    for norm in copy_sources {
        if !(norm.ends_with(".lean") || norm.ends_with(".toml")) {
            continue;
        }
        if let Some(bytes) = files.get(norm) {
            for token in KERNEL_BYPASS_TOKENS {
                if crate::integrity_kernel::contains_token(bytes, token) {
                    return Err(VerifyError::KernelIntegrityViolation {
                        path: norm.clone(),
                        token: String::from_utf8_lossy(token).into_owned(),
                    });
                }
            }
        }
    }
    Ok(())
}

/// Scan Aeneas-generated `.lean` bytes for kernel-bypass tokens before any
/// generated module is compiled, in both baseline and mutant extraction
/// paths. The pinned generator is still trusted to translate faithfully;
/// this check only ensures no bypass token reaches elaboration from any
/// source, handwritten or generated.
fn check_generated_integrity(work_dir: &Path, generated_lean_files: &[String]) -> Result<()> {
    for rel in generated_lean_files {
        let bytes = read_bounded_file(&work_dir.join(rel), MAX_ARTIFACT_BYTES)?;
        for token in KERNEL_BYPASS_TOKENS {
            if crate::integrity_kernel::contains_token(&bytes, token) {
                return Err(VerifyError::KernelIntegrityViolation {
                    path: rel.clone(),
                    token: String::from_utf8_lossy(token).into_owned(),
                });
            }
        }
    }
    Ok(())
}

fn capture_snapshot_with_reader<F>(
    manifest_rel: String,
    manifest_bytes: Vec<u8>,
    mut read_input: F,
) -> Result<(VerifyManifest, Snapshot)>
where
    F: FnMut(&str) -> Result<Vec<u8>>,
{
    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|e| {
        VerifyError::InvalidManifest(format!("manifest is not valid UTF-8: {e}"))
    })?;
    let manifest: VerifyManifest = toml::from_str(manifest_text)?;
    manifest.validate_structure()?;

    // Acquire every unique normalized input path EXACTLY ONCE across all roles.
    let unique_paths = manifest.declared_input_paths()?;
    let mut files = BTreeMap::new();
    let mut source_shas = BTreeMap::new();
    for norm in unique_paths {
        let bytes = read_input(&norm)?;
        source_shas.insert(norm.clone(), sha256_hex(&bytes));
        files.insert(norm, bytes);
    }

    let copy_sources: BTreeSet<String> = manifest
        .copy_sources
        .iter()
        .map(|p| validate_rel_path(p, "copy_sources"))
        .collect::<Result<_>>()?;
    check_kernel_integrity(&files, &copy_sources)?;

    let toolchain_norm = validate_rel_path(&manifest.toolchain_file, "toolchain_file")?;
    let toolchain_bytes = files
        .get(&toolchain_norm)
        .cloned()
        .ok_or_else(|| VerifyError::InvalidManifest("missing captured toolchain_file".into()))?;

    let expected_index_bytes = if let Some(audit) = &manifest.audit {
        let idx_norm = validate_rel_path(&audit.expected_index, "audit.expected_index")?;
        let bytes = files
            .get(&idx_norm)
            .cloned()
            .ok_or_else(|| VerifyError::InvalidManifest("missing captured expected_index".into()))?;
        let expected_claims = parse_expected_index_claims(&bytes)?;
        let idx_set: BTreeSet<&str> = expected_claims.iter().map(|c| c.theorem.as_str()).collect();
        let ob_set: BTreeSet<&str> = manifest
            .obligations
            .iter()
            .map(|o| o.submitted_theorem.as_str())
            .collect();
        if idx_set != ob_set {
            let orphan_idx: Vec<&str> = idx_set.difference(&ob_set).copied().collect();
            let unindexed_obs: Vec<&str> = ob_set.difference(&idx_set).copied().collect();
            return Err(VerifyError::InvalidManifest(format!(
                "expected_index theorems must match obligations submitted_theorems exactly (orphan_indexed={orphan_idx:?}, unindexed_obligations={unindexed_obs:?})"
            )));
        }
        Some(bytes)
    } else {
        None
    };

    for ob in &manifest.obligations {
        verify_obligation_spec_binding(
            ob,
            ob.spec_path
                .as_deref()
                .and_then(|p| validate_rel_path(p, "obligations.spec_path").ok())
                .and_then(|norm| files.get(&norm).map(Vec::as_slice)),
        )?;
    }

    let (comparator_norm, comparator_axioms) = if let Some(comp) = &manifest.comparator {
        let cfg_norm = validate_rel_path(&comp.config, "comparator.config")?;
        let cfg_bytes = files
            .get(&cfg_norm)
            .ok_or_else(|| VerifyError::InvalidManifest("missing captured comparator.config".into()))?;
        let axioms = validate_comparator_config_bytes(cfg_bytes)?;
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
            copy_sources,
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
    capture_snapshot_with_reader(manifest_rel, manifest_bytes, |norm| {
        let (_, bytes) = acquire_contained_bytes(&canonical_root, Path::new(norm), "input")?;
        Ok(bytes)
    })
}

fn write_verified_toolchain(dest: &Path, expected_bytes: &[u8], label: &str) -> Result<()> {
    if dest.exists() {
        let existing = read_bounded_file(dest, MAX_SOURCE_INPUT_BYTES)?;
        if existing != expected_bytes {
            return Err(VerifyError::InvalidManifest(format!(
                "{label} differs from declared toolchain_file"
            )));
        }
    } else {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(dest, expected_bytes)?;
    }
    Ok(())
}

fn materialize_snapshot(
    snapshot: &Snapshot,
    manifest: &VerifyManifest,
    build_root: &Path,
    work_dir: &Path,
) -> Result<()> {
    // Only materialize copy_sources into scratch (keep expected_index outside
    // execution inputs unless explicitly listed in copy_sources).
    for norm in &snapshot.copy_sources {
        let bytes = snapshot
            .files
            .get(norm)
            .ok_or_else(|| VerifyError::InvalidManifest(format!("snapshot missing {norm:?}")))?;
        let dest = build_root.join(norm);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, bytes)?;
    }
    fs::create_dir_all(work_dir)?;

    write_verified_toolchain(
        &build_root.join(&snapshot.toolchain_norm),
        &snapshot.toolchain_bytes,
        "toolchain_file",
    )?;
    write_verified_toolchain(
        &work_dir.join("lean-toolchain"),
        &snapshot.toolchain_bytes,
        "work_dir/lean-toolchain",
    )?;

    if let Some(comp_norm) = &snapshot.comparator_norm {
        let comp_cfg = build_root.join(comp_norm);
        let comp_dir = comp_cfg.parent().unwrap_or(build_root);
        write_verified_toolchain(
            &comp_dir.join("lean-toolchain"),
            &snapshot.toolchain_bytes,
            "comparator lean-toolchain",
        )?;
    }

    if manifest.proof_index_helper == Some(true) {
        fs::write(work_dir.join("ProofIndex.lean"), PROOF_INDEX_LEAN)?;
    }
    Ok(())
}

/// Validate Charon's `.llbc` JSON output before invoking Aeneas.
pub fn check_llbc(path: &Path) -> Result<()> {
    validated_llbc(path).map(drop)
}

fn validated_llbc(path: &Path) -> Result<Vec<u8>> {
    let bytes = read_bounded_file(path, MAX_ARTIFACT_BYTES).map_err(|e| {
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
    Ok(bytes)
}

/// Resolve `LEAN_PATH` for the pinned Aeneas Lean backend, prepending `work_dir`.
///
/// Caches the backend suffix per canonical `backends/lean` directory so
/// concurrent `replay_manifest` calls never contend on Lake's `.lake` lock.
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
    let lake_bin = resolve_toolchain_bin_checked("lake", "lake env printenv LEAN_PATH")?;
    let out = require_success(
        run_bounded_command(
            LEAN_PATH_TIMEOUT_SECS,
            &lake_bin,
            &args,
            &backend,
            &[],
            MAX_OUTPUT_BYTES,
            "lake env printenv LEAN_PATH",
        )?,
        "lake env printenv LEAN_PATH",
    )?;
    let base_lp = out.stdout.trim().to_string();
    Ok(format!("{}:{}", work_dir.display(), base_lp))
}

fn run_charon(
    extract: &RustExtractSpec,
    crate_name: &str,
    work_dir: &Path,
    charon_bin: &Path,
    timeout_secs: u64,
) -> Result<Vec<u8>> {
    let tmp_str = work_dir.display().to_string();

    let mut charon_args = vec![
        "rustc".to_string(),
        "--preset=aeneas".to_string(),
        "--sysroot".to_string(),
        "default".to_string(),
        "--".to_string(),
        "--crate-type=lib".to_string(),
        format!("--crate-name={crate_name}"),
        format!("--edition={}", extract.edition),
    ];
    let mut feats = extract.features.clone();
    feats.sort();
    feats.dedup();
    for feat in &feats {
        charon_args.push("--cfg".to_string());
        charon_args.push(format!("feature=\"{feat}\""));
    }
    charon_args.push(extract.entry.display().to_string());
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
    validated_llbc(&llbc_path)
}

fn translation_args(crate_name: &str, shared_host: bool) -> Vec<String> {
    // Aeneas otherwise starts a domain pool sized to the entire machine
    // in *every* slot. Let the shared replay pool own that parallelism.
    let mut aeneas_args = vec!["-no-progress-bar".to_string()];
    if shared_host {
        aeneas_args.push("-sequential".to_string());
    }
    aeneas_args.extend(["-backend".into(), "lean".into(), format!("{crate_name}.llbc")]);
    aeneas_args
}

fn run_aeneas(
    work_dir: &Path,
    aeneas_bin: &Path,
    args: &[String],
    timeout_secs: u64,
) -> Result<Vec<String>> {
    let before = list_lean_files_in_dir(work_dir)?;
    let tmp_str = work_dir.display().to_string();
    require_success(
        run_bounded_command(
            timeout_secs,
            aeneas_bin,
            args,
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
    json: bool,
) -> Result<CmdOutcome> {
    let mut args = vec![
        "-j1".to_string(),
        format!("-M{memory_mib}"),
        "-DwarningAsError=true".to_string(),
    ];
    // Structured diagnostics for negative-classified handwritten modules:
    // severity boundaries keep program output out of error records.
    if json {
        args.push("--json".to_string());
    }
    if emit_olean {
        args.push("-o".to_string());
        args.push(format!("{module_name}.olean"));
    }
    args.push(format!("{module_name}.lean"));
    let tmp_str = work_dir.display().to_string();
    let lean_bin = resolve_toolchain_bin_checked("lean", &format!("lean {module_name}"))?;
    run_bounded_command(
        timeout_secs,
        &lean_bin,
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

/// Acceptance policy: bump when negative-control classification or obligation
/// checking changes what evidence a receipt certifies, so receipts from
/// older policies fail freshness instead of silently inheriting weaker
/// rules. @5: conjunctive full-shape markers for every multi-part Lean
/// diagnostic, engine/handwritten marker separation, per-record
/// expectation matching (full-review H1+M2).
/// @6 recognizes secondary Lean diagnostics only alongside an independent
/// proof rejection and binds sorryAx reports to declared theorems.
/// @7 permits paired Unit exhaustiveness consequences of a rejected Bool branch.
/// @8 accepts the pinned Aeneas scalar_tac failure with its solver note and goal.
/// @9 requires a recognized diagnostic origin and anchored message, and
/// allows equation rewrite fallout only alongside independent evidence.
/// @10 treats kernel resource failures as inconclusive and credits only
/// listed kernel type errors.
const REPLAY_POLICY_VERSION: &str = "engine-driver@10";

fn parse_expected_index_ordered(expected_bytes: &[u8]) -> Result<Vec<RawProofClaim>> {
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
    let mut seen = BTreeSet::new();
    for claim in &raw.claims {
        if !seen.insert(claim.theorem.as_str()) {
            return Err(VerifyError::AuditFailed(format!(
                "duplicate theorem {:?} in expected_index",
                claim.theorem
            )));
        }
    }
    Ok(raw.claims)
}

fn parse_expected_index_claims(expected_bytes: &[u8]) -> Result<Vec<ClaimRecord>> {
    Ok(normalize_claims(parse_expected_index_ordered(
        expected_bytes,
    )?))
}

/// One record per way an audit differs from the reviewed index. A record
/// names the claim that changed and, for its lists, only the entries added or
/// removed, so nothing that stayed the same can satisfy `expect_substring`.
fn index_differences(actual: &RawProofIndex, expected: &RawProofIndex) -> Vec<String> {
    let mut records = Vec::new();
    if actual.lean != expected.lean {
        records.push(format!(
            "Lean version changed from {} to {}",
            expected.lean, actual.lean
        ));
    }
    let find = |index: &'_ RawProofIndex, theorem: &str| {
        index.claims.iter().position(|c| c.theorem == theorem)
    };
    for old in &expected.claims {
        let theorem = &old.theorem;
        let Some(new) = find(actual, theorem).map(|i| &actual.claims[i]) else {
            records.push(format!("theorem {theorem}: claim removed"));
            continue;
        };
        if new.statement != old.statement {
            records.push(format!(
                "theorem {theorem}: statement changed\nfrom: {}\nto: {}",
                old.statement, new.statement
            ));
        }
        for (label, before, after) in [
            ("axioms", &old.axioms, &new.axioms),
            (
                "selected dependencies",
                &old.direct_selected_dependencies,
                &new.direct_selected_dependencies,
            ),
        ] {
            if before == after {
                continue;
            }
            let only = |from: &[String], other: &[String]| {
                from.iter()
                    .filter(|name| !other.contains(name))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            records.push(format!(
                "theorem {theorem}: {label} changed, added [{}], removed [{}]",
                only(after, before),
                only(before, after)
            ));
        }
    }
    for new in &actual.claims {
        if find(expected, &new.theorem).is_none() {
            records.push(format!("theorem {}: claim added", new.theorem));
        }
    }
    if records.is_empty() {
        records.push("claim order or unindexed fields differ from expected_index".into());
    }
    records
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
                let record = format!("theorem {:?} uses non-standard axiom {ax:?}", claim.theorem);
                return Err(AuditError::SemanticMismatch {
                    records: vec![record.clone()],
                    detail: record,
                });
            }
            if !allowed.contains(ax.as_str()) {
                let record = format!("theorem {:?} uses disallowed axiom {ax:?}", claim.theorem);
                return Err(AuditError::SemanticMismatch {
                    detail: format!("{record} (allowed: {:?})", audit_spec.allowed_axioms),
                    records: vec![record],
                });
            }
            axioms_union.insert(ax.clone());
        }
    }

    let expected_val: Value = serde_json::from_slice(expected_bytes).map_err(|e| {
        AuditError::Malformed(format!("expected_index is not valid JSON: {e}"))
    })?;
    if checked_val != expected_val {
        let expected: RawProofIndex = serde_json::from_value(expected_val.clone())
            .map_err(|e| AuditError::Malformed(format!("expected_index schema mismatch: {e}")))?;
        return Err(AuditError::SemanticMismatch {
            records: index_differences(&raw, &expected),
            detail: format!(
                "audit output differs from expected_index {:?}.\nactual:\n{checked_val:#}\nexpected:\n{expected_val:#}",
                audit_spec.expected_index.display()
            ),
        });
    }

    let claims = normalize_claims(raw.claims);
    Ok(AuditResult {
        lean_version: raw.lean,
        claims,
        axioms_union: axioms_union.into_iter().collect(),
    })
}

fn validate_theorem_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
        })
    {
        return Err(VerifyError::AuditFailed(format!(
            "invalid theorem identifier {name:?} in expected_index"
        )));
    }
    Ok(())
}

fn namespaced_proof_index_lean() -> String {
    let body = PROOF_INDEX_LEAN
        .strip_prefix("import Lean\n")
        .unwrap_or(PROOF_INDEX_LEAN);
    format!("import Lean\nnamespace __BrainVerifyProofIndex\n{body}\nend __BrainVerifyProofIndex\n")
}

fn compute_extraction_snapshot_sha256(
    work_dir: &Path,
    generated_lean_files: &[String],
) -> Result<Option<String>> {
    if generated_lean_files.is_empty() {
        return Ok(None);
    }
    let mut sorted = generated_lean_files.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    for rel in sorted {
        let bytes = read_bounded_file(&work_dir.join(&rel), MAX_ARTIFACT_BYTES)?;
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(Some(format!("{:x}", hasher.finalize())))
}

fn generated_lean_module_names(generated_lean_files: &[String]) -> Vec<String> {
    let mut mods: Vec<String> = generated_lean_files
        .iter()
        .filter_map(|f| f.strip_suffix(".lean").map(str::to_string))
        .collect();
    mods.sort();
    mods
}

/// Write and execute an engine-controlled audit driver importing a namespaced
/// copy of the embedded `ProofIndex` helper and the manifest's compiled proof
/// modules. Verifies EVERY `[[obligations]]` entry in the Lean 4 kernel:
/// 1. `expected_prop_name` originates from `expected_prop_module`.
/// 2. `submitted_theorem` is a theorem whose kernel type matches `expected_prop_name`
///    (via `Lean.addDecl` kernel check — rejecting `True` or any weaker theorem!).
/// 3. For `obligation_kind = "rust_impl"`, `target_symbol` originates from the
///    fresh Charon/Aeneas extraction (`generated_mods`) AND actually occurs inside
///    `expected_prop_name`'s elaborated Lean expression (`Expr.getUsedConstantsAsSet`).
fn run_engine_audit_driver(
    manifest: &VerifyManifest,
    work_dir: &Path,
    lean_path_val: &str,
    opts: &ReplayOptions,
    expected_bytes: &[u8],
    generated_lean_files: &[String],
    collect_imports: bool,
) -> Result<CmdOutcome> {
    let expected_claims = parse_expected_index_ordered(expected_bytes)?;
    let mut thm_literals = Vec::with_capacity(expected_claims.len());
    for claim in &expected_claims {
        validate_theorem_name(&claim.theorem)?;
        thm_literals.push(format!("`{}", claim.theorem));
    }

    fs::write(
        work_dir.join("__brain_verify_proof_index.lean"),
        namespaced_proof_index_lean(),
    )?;
    require_success(
        run_lean_module(
            "__brain_verify_proof_index",
            true,
            work_dir,
            lean_path_val,
            opts.timeout_secs,
            opts.memory_mib,
            false,
        )?,
        "lean __brain_verify_proof_index",
    )?;

    let mut driver = String::from("import __brain_verify_proof_index\n");
    // A narrow generated root need not import every sibling. Still link the
    // entire extraction in the authoritative positive and survivor audits.
    if let Some(extract) = manifest.rust_extract.as_ref().filter(|e| e.lean_root_imports.is_some()) {
        for group in &extract.lean_partitions {
            driver.push_str(&format!("import {}\n", group.module));
        }
    }
    for module in &manifest.lean_modules {
        if module.emit_olean && module.name != "ProofIndex" {
            driver.push_str(&format!("import {}\n", module.name));
        }
    }
    let gen_mods = generated_lean_module_names(generated_lean_files);
    let gen_mod_lits: Vec<String> = gen_mods.iter().map(|m| format!("`{m}")).collect();
    let allowed_lits: Vec<String> = manifest
        .audit
        .as_ref()
        .map(|a| a.allowed_axioms.iter().map(|x| format!("`{x}")).collect())
        .unwrap_or_default();

    driver.push_str("\nopen Lean in\nrun_cmd Elab.Command.liftTermElabM do\n");
    driver.push_str(&format!(
        "  let genMods : Array Name := #[{}]\n",
        gen_mod_lits.join(", ")
    ));
    driver.push_str(&format!(
        "  let allowedAxioms : Array Name := #[{}]\n",
        allowed_lits.join(", ")
    ));
    driver.push_str(
        r#"  let checkObligation (obId : String) (checkName : Name) (isRustImpl : Bool) (targetOpt : Option Name) (wantMod propName thmName : Name) : MetaM Unit := do
    let env ← getEnv
    let some propInfo := env.find? propName
      | throwError s!"obligation {obId}: expected_prop_name {propName} not found"
    let some propModIdx := env.getModuleIdxFor? propName
      | throwError s!"obligation {obId}: expected_prop_name {propName} not from an imported module"
    let propMod := env.allImportedModuleNames[propModIdx]!
    unless propMod == wantMod do
      throwError s!"obligation {obId}: expected_prop_name {propName} came from {propMod}, expected {wantMod}"
    if propInfo.isTheorem || propName == thmName then
      throwError s!"obligation {obId}: expected_prop_name {propName} must be a def/abbrev distinct from submitted_theorem {thmName}"
    let some thmInfo := env.find? thmName
      | throwError s!"obligation {obId}: submitted_theorem {thmName} not found"
    unless thmInfo.isTheorem do
      throwError s!"obligation {obId}: submitted_theorem {thmName} is not a theorem"
    let axioms ← collectAxioms thmName
    for ax in axioms do
      unless allowedAxioms.contains ax do
        throwError s!"obligation {obId}: submitted_theorem {thmName} uses disallowed axiom {ax}"
    if isRustImpl then
      let some targetName := targetOpt
        | throwError s!"obligation {obId}: rust_impl missing target_symbol"
      let some _targetInfo := env.find? targetName
        | throwError s!"obligation {obId}: target_symbol {targetName} not found in Lean environment"
      let some tModIdx := env.getModuleIdxFor? targetName
        | throwError s!"obligation {obId}: target_symbol {targetName} has no imported module origin"
      let tMod := env.allImportedModuleNames[tModIdx]!
      unless genMods.contains tMod do
        throwError s!"obligation {obId}: target_symbol {targetName} originated in {tMod}, not fresh extraction {genMods}"
      let used := (propInfo.value?.getD propInfo.type).getUsedConstantsAsSet
      unless used.contains targetName do
        throwError s!"obligation {obId}: expected_prop_name {propName} does not reference target_symbol {targetName}"
    -- Kernel typecheck binding @submitted_theorem : expected_prop_name
    unless propInfo.levelParams.length == thmInfo.levelParams.length do
      throwError s!"obligation {obId}: universe arity mismatch between {propName} ({propInfo.levelParams.length}) and {thmName} ({thmInfo.levelParams.length})"
    let lvls := propInfo.levelParams.map Level.param
    unless (← Meta.isProp (mkConst propName lvls)) do
      throwError s!"obligation {obId}: expected_prop_name {propName} is not a closed Prop"
    let decl : Declaration := Declaration.thmDecl (TheoremVal.mk (ConstantVal.mk checkName propInfo.levelParams (mkConst propName lvls)) (mkConst thmName lvls) [checkName])
    addDecl decl
"#,
    );
    let needs_totality_helper = manifest.obligations.iter().any(|ob| ob.proves_totality);
    if needs_totality_helper {
        driver.push_str(
            r#"  let checkTotalityObligation (obId : String) (totCheckName nonVacCheckName : Name) (wantMod fnName thmName : Name) (domInfoOpt : Option (Name × Name)) : MetaM Unit := do
    let env ← getEnv
    let resName : Name := `Aeneas.Std.Result
    let okName : Name := `Aeneas.Std.Result.ok
    let some fnInfo := env.find? fnName
      | throwError s!"obligation {obId}: totality target {fnName} missing"
    let some thmInfo := env.find? thmName
      | throwError s!"obligation {obId}: totality submitted_theorem {thmName} missing"
    unless fnInfo.levelParams.isEmpty && thmInfo.levelParams.isEmpty do
      throwError s!"obligation {obId}: polymorphic totality obligations are unsupported"
    let (goal, nonVacOpt) ← Meta.forallTelescopeReducing fnInfo.type fun xs retTy => do
      let fnApp := mkAppN (mkConst fnName []) xs
      let retWhnf ← Meta.whnfD retTy
      unless retWhnf.isAppOfArity resName 1 do
        throwError s!"obligation {obId}: target {fnName} return type {retTy} is not Aeneas.Std.Result α"
      let alpha := retWhnf.appArg!
      let exBody ← Meta.withLocalDeclD `out alpha fun outVar => do
        let okApp ← Meta.mkAppOptM okName #[some alpha, some outVar]
        let eq ← Meta.mkEq fnApp okApp
        let pred ← Meta.mkLambdaFVars #[outVar] eq
        Meta.mkAppOptM ``Exists #[some alpha, some pred]
      match domInfoOpt with
      | none =>
        return (← Meta.mkForallFVars xs exBody, none)
      | some (domName, _witnessThm) =>
        let some domInfo := env.find? domName
          | throwError s!"obligation {obId}: domain_pred_name {domName} not found"
        let some domModIdx := env.getModuleIdxFor? domName
          | throwError s!"obligation {obId}: domain_pred_name {domName} has no imported module origin"
        let domMod := env.allImportedModuleNames[domModIdx]!
        unless domMod == wantMod do
          throwError s!"obligation {obId}: domain_pred_name {domName} came from {domMod}, expected {wantMod}"
        if domInfo.isTheorem || domName == thmName then
          throwError s!"obligation {obId}: domain_pred_name {domName} must be a def/abbrev distinct from submitted_theorem {thmName}"
        let domApp := mkAppN (mkConst domName (domInfo.levelParams.map Level.param)) xs
        unless (← Meta.isProp domApp) do
          throwError s!"obligation {obId}: domain_pred_name {domName} applied to target args is not a Prop"
        let tot ← Meta.mkForallFVars xs (← mkArrow domApp exBody)
        let emptyDom ← Meta.mkForallFVars xs (← mkArrow domApp (mkConst ``False []))
        let nonVac := mkApp (mkConst ``Not []) emptyDom
        return (tot, some nonVac)
    let totDecl : Declaration := Declaration.thmDecl
      (TheoremVal.mk (ConstantVal.mk totCheckName [] goal) (mkConst thmName []) [totCheckName])
    addDecl totDecl
    if let some (_, witnessThm) := domInfoOpt then
      let some wInfo := env.find? witnessThm
        | throwError s!"obligation {obId}: domain_witness_theorem {witnessThm} not found"
      unless wInfo.isTheorem && wInfo.levelParams.isEmpty do
        throwError s!"obligation {obId}: domain_witness_theorem {witnessThm} must be a monomorphic theorem"
      let wAxioms ← collectAxioms witnessThm
      for ax in wAxioms do
        unless allowedAxioms.contains ax do
          throwError s!"obligation {obId}: domain_witness_theorem {witnessThm} uses disallowed axiom {ax}"
      let nvGoal := nonVacOpt.get!
      let nvDecl : Declaration := Declaration.thmDecl
        (TheoremVal.mk (ConstantVal.mk nonVacCheckName [] nvGoal) (mkConst witnessThm []) [nonVacCheckName])
      addDecl nvDecl
"#,
        );
    }
    for (idx, ob) in manifest.obligations.iter().enumerate() {
        let is_rust = ob.obligation_kind == crate::manifest::ObligationKind::RustImpl;
        let target_expr = match &ob.target_symbol {
            Some(sym) => format!("(some `{sym})"),
            None => "none".to_string(),
        };
        let sanitized: String = ob
            .id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let safe_id = format!("{idx}_{sanitized}");
        let check_name = format!("__bv_ob_check_{safe_id}");
        driver.push_str(&format!(
            "  checkObligation \"{safe_id}\" `{check_name} {is_rust} {target_expr} `{prop_mod} `{prop_name} `{thm_name}\n",
            prop_mod = ob.expected_prop_module,
            prop_name = ob.expected_prop_name,
            thm_name = ob.submitted_theorem,
        ));
        if ob.proves_totality {
            let target_sym = ob.target_symbol.as_deref().unwrap_or("");
            let dom_expr = match (&ob.domain_pred_name, &ob.domain_witness_theorem) {
                (Some(dom), Some(wit)) => format!("(some (`{dom}, `{wit}))"),
                _ => "none".to_string(),
            };
            let tot_check = format!("__bv_tot_check_{safe_id}");
            let nv_check = format!("__bv_nv_check_{safe_id}");
            driver.push_str(&format!(
                "  checkTotalityObligation \"{safe_id}\" `{tot_check} `{nv_check} `{prop_mod} `{target_sym} `{thm_name} {dom_expr}\n",
                prop_mod = ob.expected_prop_module,
                thm_name = ob.submitted_theorem,
            ));
        }
    }
    if collect_imports {
        imports::emit(&mut driver, manifest, &thm_literals);
    }
    driver.push_str(&format!(
        "  __BrainVerifyProofIndex.printProofIndex #[{}]\n",
        thm_literals.join(", ")
    ));
    fs::write(work_dir.join("__brain_verify_audit.lean"), driver)?;

    run_lean_module(
        "__brain_verify_audit",
        false,
        work_dir,
        lean_path_val,
        opts.timeout_secs,
        opts.memory_mib,
        false,
    )
}

fn should_auto_compile_proof_index(manifest: &VerifyManifest) -> bool {
    manifest.proof_index_helper == Some(true)
        && !manifest.lean_modules.iter().any(|m| m.name == "ProofIndex")
}

struct PositiveBuild {
    audit: Option<AuditResult>,
    imports: Option<imports::Imports>,
    partition: Option<partition::Partition>,
    proofs: Option<proofs::Proofs>,
}

fn run_lean_and_audit(
    manifest: &VerifyManifest,
    ctx: &proofs::Context<'_>,
    workers: Option<&ReplayWorkers<'_>>,
    expected_index_bytes: Option<&[u8]>,
    generated_lean_files: &[String],
    profile: &mut ReplayProfile,
) -> Result<PositiveBuild> {
    let (work_dir, lean_path_val, opts) = (ctx.work, ctx.lp, ctx.opts);
    let partition = partition::Partition::prepare(
        manifest,
        generated_lean_files,
        work_dir,
        lean_path_val,
        opts,
        profile,
    )?;
    let mut proofs = partition
        .as_ref()
        .filter(|p| p.named())
        .map(proofs::Proofs::new);
    if proofs.is_none()
        && manifest
            .rust_extract
            .as_ref()
            .is_some_and(|e| !e.lean_partitions.is_empty())
    {
        return Err(VerifyError::Toolchain(
            "cannot build declared lean_partitions from this extraction".into(),
        ));
    }
    // A prepared partition has already installed the first module (the
    // generated root) and every generated prerequisite.
    let remaining = &manifest.lean_modules[usize::from(partition.is_some())..];
    let serial = if let Some(graph) = &mut proofs {
        graph.positive(remaining, ctx, workers, profile)?;
        &[][..]
    } else {
        remaining
    };
    for module in serial {
        let start = Instant::now();
        require_success(
            run_lean_module(
                &module.name,
                module.emit_olean,
                work_dir,
                lean_path_val,
                opts.timeout_secs,
                opts.memory_mib,
                false,
            )?,
            &format!("lean {}", module.name),
        )?;
        if let Some(timing) = profile.modules.get_mut(&module.name) {
            timing.positive(start.elapsed());
        }
    }
    if let Some(audit) = &manifest.audit {
        // Compile the declared audit module for compatibility, but ignore its
        // stdout; proof provenance comes solely from the engine-owned driver.
        require_success(
            run_lean_module(
                &audit.module,
                false,
                work_dir,
                lean_path_val,
                opts.timeout_secs,
                opts.memory_mib,
                false,
            )?,
            &format!("lean {}", audit.module),
        )?;
        let expected = expected_index_bytes.ok_or_else(|| {
            VerifyError::AuditFailed("missing expected_index bytes during replay".into())
        })?;
        let collect_imports = opts.run_negatives && imports::enabled(manifest);
        let origins = partition.as_ref().map(partition::Partition::origins);
        let out = require_success(
            run_engine_audit_driver(
                manifest,
                work_dir,
                lean_path_val,
                opts,
                expected,
                origins.as_deref().unwrap_or(generated_lean_files),
                collect_imports,
            )?,
            "lean __brain_verify_audit",
        )?;
        let (index, imports) = if collect_imports {
            imports::split(&out.stdout, &manifest.lean_modules)
        } else {
            (out.stdout.as_str(), None)
        };
        let parsed = audit_claims_and_compare(index, audit, expected)?;
        return Ok(PositiveBuild {
            audit: Some(parsed),
            imports,
            partition,
            proofs,
        });
    }
    Ok(PositiveBuild {
        audit: None,
        imports: None,
        partition,
        proofs,
    })
}

#[allow(clippy::too_many_arguments)]
fn compute_obligation_digest(
    manifest_sha256: &str,
    source_shas: &BTreeMap<String, String>,
    claims: &[ClaimRecord],
    axioms_union: &[String],
    proof_index_helper_sha256: Option<&str>,
    expected_index_sha256: Option<&str>,
    extraction_snapshot_sha256: Option<&str>,
    verified_obligations: &[VerifiedObligation],
    comparator: Option<&ComparatorReport>,
) -> String {
    let payload = serde_json::json!({
        "replay_policy": REPLAY_POLICY_VERSION,
        "manifest_sha256": manifest_sha256,
        "source_shas": source_shas,
        "claims": claims,
        "axioms_union": axioms_union,
        "proof_index_helper_sha256": proof_index_helper_sha256,
        "expected_index_sha256": expected_index_sha256,
        "extraction_snapshot_sha256": extraction_snapshot_sha256,
        "verified_obligations": verified_obligations,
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

/// Severity of one Lean diagnostic record, by its `<file>:<line>:<col>:`
/// header (plain `: error:` or qualified `: error(code):` shape). Returns
/// `None` for non-header lines (`#eval` output, message continuations),
/// which never classify on their own.
fn diagnostic_header(line: &str) -> Option<(&str, &str)> {
    for sev in ["error", "warning", "information"] {
        let needle = format!(": {sev}");
        let mut search = line;
        let mut offset = 0usize;
        while let Some(pos) = search.find(&needle) {
            let abs = offset + pos;
            let after = &line[abs + needle.len()..];
            let next_ok = after.starts_with(':') || after.starts_with('(');
            if next_ok {
                let mut parts = line[..abs].rsplit(':');
                let col_ok = parts
                    .next()
                    .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
                let line_ok = parts
                    .next()
                    .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
                if col_ok && line_ok {
                    let (_, body) = after.split_once(':')?;
                    return Some((sev, body.trim_start_matches(' ')));
                }
            }
            search = &line[abs + 1..];
            offset = abs + 1;
        }
    }
    None
}

/// Split combined Lean output into `(severity, record_text)` diagnostics. A
/// record starts at a severity header line; following non-header lines
/// (multi-line messages, `#eval` output) attach to the open record, and
/// leading non-header output is dropped: only error records gate credit.
fn split_lean_diagnostics(combined: &str) -> Vec<(String, String)> {
    let mut records: Vec<(String, String)> = Vec::new();
    for line in combined.split_inclusive('\n') {
        if let Some((sev, body)) = diagnostic_header(line) {
            records.push((sev.to_string(), body.to_string()));
        } else if let Some((_, text)) = records.last_mut() {
            text.push_str(line);
        }
    }
    records
}

// UTF-8 is self-synchronizing. For valid Rust strings byte containment
// matches substring containment. Folding is ASCII-only, as in Lean's markers.
// One flag per phrase, one conjunction per shape, never across records.
fn matches_any(flags: impl Iterator<Item = bool>) -> bool {
    policy::any(&flags.collect::<Vec<_>>())
}

fn matches_all(record: &str, phrases: &[&str]) -> bool {
    policy::all(&phrases.iter().map(|s| record.contains(s)).collect::<Vec<_>>())
}

fn is_inconclusive_lean_diagnostic(record: &str) -> bool {
    let lower = record.to_ascii_lowercase();
    matches_any(policy::VETO.iter().map(|s| lower.contains(s)))
        || record.contains(policy::PANIC)
        || matches_all(&lower, policy::MISSING)
}

/// Whether a single diagnostic is an affirmative proof/typecheck rejection.
///
/// Every multi-part genuine diagnostic is a CONJUNCTION: all phrases must
/// occur in the same message, so a bare `IO.userError` carrying one short
/// phrase ("type mismatch", "Function expected", ...) is inconclusive.
/// Each conjunction below was transcribed from a genuine Lean 4.36
/// diagnostic; single-phrase markers that no genuine diagnostic emits
/// (lowercase "type mismatch", "application type mismatch",
/// "invalid alternative", "no goals to be solved", bare
/// "simp made no progress") were deleted, not shaped.
///
/// `engine_path` separates engine-authored audit markers ("obligation ",
/// "unapproved axiom", "expected a theorem, got") from handwritten-module
/// diagnostics: they never apply on the handwritten path, and the audit
/// step runs only after every module step exited 0 (so its failures come
/// from the driver itself, not mutant re-elaboration). Atomic single-line
/// diagnostics (sorry, backtick simp, capital No-goals) are complete as
/// observed, and kernel type errors match the listed message prefixes.
/// Both apply on both paths.
///
/// Residual trust (documented): arbitrary Lean metaprograms can
/// manufacture even a full shape, so negative sources remain trusted
/// to be operator-authored tests rather than adversarial payloads.
fn is_affirmative_proof_rejection(combined: &str, engine_path: bool) -> bool {
    // Check the beginning of the diagnostic, never an embedded example,
    // a quoted guard_msgs expectation, or an arbitrary continuation line.
    let message = combined.trim_end();
    let lower = message.to_ascii_lowercase();
    policy::affirmative(
        matches_any(policy::STRUCTURED.iter().map(|parts| {
            message.starts_with(parts[0]) && matches_all(message, parts)
        })),
        matches_any(
            policy::ATOMIC
                .iter()
                .map(|m| message == *m)
                .chain(policy::KERNEL.iter().map(|m| message.starts_with(m))),
        ),
        matches_any(policy::ENGINE.iter().map(|m| message.starts_with(m))),
        engine_path,
        matches_any(policy::TACTIC.iter().map(|parts| {
            lower.strip_prefix(parts[0]).is_some_and(|text| {
                let quote = if parts[0].ends_with('`') { '`' } else { '\'' };
                text.split_once(quote).is_some_and(|(name, rest)| {
                    !name.is_empty() && !name.contains('\n')
                        && rest.strip_prefix(' ').and_then(|s| s.strip_prefix(parts[1]))
                            .is_some_and(|tail| tail.is_empty() || tail.starts_with([':', '\n']))
                })
            })
        })),
        message.starts_with(policy::GOALS),
        crate::contains_token(message.as_bytes(), policy::TURNSTILE),
    )
}

/// Match a negative's `expect_substring` against the DECODED rejection
/// diagnostics, or for an index mismatch the records of what differs — never raw serialized output, where JSON escaping hides
/// quoted text and information records plus metadata keys (`endPos`)
/// forge false attributions. The complete expectation must occur within
/// ONE eligible record: joining records would manufacture substrings
/// across diagnostic boundaries that no diagnostic emitted. The raw
/// output rides along for mismatch troubleshooting only.
fn check_negative_expectation(
    search_records: &[String],
    raw_output: &str,
    expected_sub: &str,
    neg_name: &str,
) -> Result<()> {
    if matches_any(search_records.iter().map(|r| r.contains(expected_sub))) {
        return Ok(());
    }
    Err(VerifyError::NegativeMismatch {
        name: neg_name.to_string(),
        detail: format!(
            "mutant failed as expected, but no single rejection diagnostic contained {expected_sub:?}.\n--- searched ---\n{}\n--- raw output ---\n{raw_output}",
            search_records.join("\n")
        ),
    })
}

fn evaluate_negative_module_step(
    neg_name: &str,
    module_name: &str,
    mut_gen_mods: &[String],
    out: CmdOutcome,
    expect_substring: Option<&str>,
    json_obligations: Option<&[crate::manifest::ObligationSpec]>,
) -> Result<Option<(Vec<String>, String)>> {
    // Generated extraction modules and unchanged ProofIndex helper MUST
    // compile cleanly so negative-control credit requires handwritten
    // proof or audit-driver rejection, never broken generated defs.
    if module_name == "ProofIndex" || mut_gen_mods.iter().any(|m| m == module_name) {
        require_success(out, &format!("mutant {module_name}")).map_err(|e| {
            VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!(
                    "generated extraction or helper module {module_name:?} failed to compile before handwritten proofs were checked: {e}"
                ),
            }
        })?;
        return Ok(None);
    }
    if let Some(obligations) = json_obligations {
        classify_negative_lean_json(neg_name, &format!("lean {module_name}"), &out, obligations)
    } else {
        classify_negative_lean_outcome(
            neg_name,
            &format!("lean {module_name}"),
            &out,
            expect_substring,
        )
    }
}

/// Shared process-level gate for negative-control Lean classification:
/// infrastructure failures (timeout/kill/truncation/non-1 exit) are
/// inconclusive; success is `Ok(None)` (no failure to credit); otherwise
/// returns the combined output for diagnostic classification.
fn negative_outcome_gate(
    neg_name: &str,
    step: &str,
    out: &CmdOutcome,
) -> Result<Option<String>> {
    let clean = !(out.timed_out
        || out.pipes_open
        || out.killed_by_signal
        || out.stdout_truncated
        || out.stderr_truncated);
    let (success, candidate) = policy::process(clean, out.success, out.exit_code == 1);
    if !clean {
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!(
                "{step} hit inconclusive infrastructure failure (exit={}, timed_out={}, pipes_open={}, killed={}, stdout_trunc={}, stderr_trunc={})",
                out.exit_code, out.timed_out, out.pipes_open, out.killed_by_signal, out.stdout_truncated, out.stderr_truncated
            ),
        });
    }
    if success {
        return Ok(None);
    }
    if !candidate {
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

/// Classify a failed `lean --json` handwritten-module step: parse the
/// structured diagnostics and require a genuine rejection. Every other
/// error must be a recognized secondary diagnostic. Severity boundaries are
/// authoritative, so `#eval`/information output can never join an error
/// record regardless of ordering. Anything unparseable, any non-blank
/// stderr (lean prints nothing there), and any zero-error failure are
/// inconclusive. On credit returns `(search_text, raw)`: `expect_substring`
/// matches the DECODED error messages (no JSON escaping, no information
/// records, no serialization metadata); the raw output is preserved for
/// troubleshooting mismatch details.
fn classify_negative_lean_json(
    neg_name: &str,
    step: &str,
    out: &CmdOutcome,
    obligations: &[crate::manifest::ObligationSpec],
) -> Result<Option<(Vec<String>, String)>> {
    let combined = match negative_outcome_gate(neg_name, step, out)? {
        None => return Ok(None),
        Some(combined) => combined,
    };
    if !out.stderr.trim().is_empty() {
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!(
                "{step} emitted unstructured stderr alongside --json diagnostics (inconclusive):\n{}",
                out.stderr
            ),
        });
    }
    let mut errors: Vec<String> = Vec::new();
    let mut independent = Vec::new();
    let mut missing_unit_case = false;
    let mut rejected_bool_branch = false;
    for line in out.stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let diag: diagnostics::Diagnostic = serde_json::from_str(line).map_err(|e| {
            VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!("{step} emitted unparseable --json diagnostics (inconclusive): {e}"),
            }
        })?;
        if diag.severity != "error" {
            continue;
        }
        let err = &diag.data;
        let veto = is_inconclusive_lean_diagnostic(err);
        let ancillary = diag.unused_simp_argument() || diag.missing_unit_case()
            || diag.failed_equation_rewrite();
        missing_unit_case |= diag.missing_unit_case();
        rejected_bool_branch |= diag.invalid_unit_alternative();
        let (admissible, primary, searchable) = policy::classify(
            veto,
            diag.primary_origin(),
            is_affirmative_proof_rejection(err, false),
            ancillary,
            diag.reports_declared_sorry(obligations),
        );
        if veto {
            return Err(VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!(
                    "{step} reported inconclusive Lean resource/import/IO/parser failure:\n{err}"
                ),
            });
        }
        if !admissible {
            return Err(VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!(
                    "{step} failed with an unrecognized error diagnostic (inconclusive, not proof evidence):\n{err}"
                ),
            });
        }
        independent.push(primary);
        if searchable {
            errors.push(diag.data);
        }
    }
    if !policy::accept_records(&independent, missing_unit_case, rejected_bool_branch) {
        let reason = if missing_unit_case && !rejected_bool_branch {
            "reported an unpaired missing match alternative"
        } else {
            "exited 1 with no independent proof rejection"
        };
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!("{step} {reason}:\n{combined}"),
        });
    }
    Ok(Some((errors, combined)))
}

pub(crate) fn classify_negative_lean_outcome(
    neg_name: &str,
    step: &str,
    out: &CmdOutcome,
    _expect_substring: Option<&str>,
) -> Result<Option<(Vec<String>, String)>> {
    // Plaintext per-record classification, used ONLY for the engine-fixed
    // audit-driver step: that file contains no `#eval`, and its single
    // terminal print is unreachable on failure paths (the `run_cmd` block
    // aborts at the first check failure), so failure output is pure
    // diagnostics and every non-header line is a genuine continuation.
    // Handwritten mutant modules use `classify_negative_lean_json`.
    let combined = match negative_outcome_gate(neg_name, step, out)? {
        None => return Ok(None),
        Some(combined) => combined,
    };
    // Per-record classification: EVERY error record must be a recognized
    // proof/typecheck rejection. Ordinary program output (`#eval`) is not a
    // record and can never forge credit; any unrecognized or
    // infrastructure error record vetoes, including mixed failures.
    let errors: Vec<String> = split_lean_diagnostics(&combined)
        .into_iter()
        .filter(|(sev, _)| sev == "error")
        .map(|(_, text)| text)
        .collect();
    if errors.is_empty() {
        return Err(VerifyError::NegativeMismatch {
            name: neg_name.to_string(),
            detail: format!(
                "{step} exited 1 with no error diagnostic to classify:\n{combined}"
            ),
        });
    }
    for err in &errors {
        if is_inconclusive_lean_diagnostic(err) {
            return Err(VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!(
                    "{step} reported inconclusive Lean resource/import/IO/parser failure:\n{err}"
                ),
            });
        }
        if !is_affirmative_proof_rejection(err, true) {
            return Err(VerifyError::NegativeMismatch {
                name: neg_name.to_string(),
                detail: format!(
                    "{step} failed with an unrecognized error diagnostic (inconclusive, not proof evidence):\n{err}"
                ),
            });
        }
    }
    Ok(Some((errors, combined)))
}

fn expected_manifest_input_keys(manifest: &VerifyManifest) -> Result<BTreeSet<String>> {
    manifest.declared_input_paths()
}

fn reconstruct_axioms_union(claims: &[ClaimRecord], comparator_axioms: &[String]) -> Vec<String> {
    let mut union = BTreeSet::new();
    for c in claims {
        for ax in &c.axioms {
            union.insert(ax.clone());
        }
    }
    for ax in comparator_axioms {
        union.insert(ax.clone());
    }
    union.into_iter().collect()
}

fn verify_obligation_spec_binding(
    ob: &crate::manifest::ObligationSpec,
    bytes_opt: Option<&[u8]>,
) -> Result<()> {
    let ob_id = ob.id.as_str();
    let Some(sp) = ob.spec_path.as_deref() else {
        if ob.proves_totality {
            return Err(VerifyError::InvalidManifest(format!(
                "obligation {ob_id:?} with proves_totality=true requires spec_path"
            )));
        }
        return Ok(());
    };
    let want = ob.spec_sha256.as_deref().ok_or_else(|| {
        VerifyError::InvalidManifest(format!(
            "obligation {ob_id:?} with spec_path {sp:?} requires spec_sha256"
        ))
    })?;
    let bytes = bytes_opt.ok_or_else(|| {
        VerifyError::InvalidManifest(format!(
            "missing captured spec_path {sp:?} for obligation {ob_id:?}"
        ))
    })?;
    let spec: crate::triage::ProofGoalSpec = serde_json::from_slice(bytes).map_err(|e| {
        VerifyError::InvalidManifest(format!(
            "obligation {ob_id:?} spec {sp:?} is not valid ProofGoalSpec JSON: {e}"
        ))
    })?;
    crate::triage::validate_spec(&spec)?;
    let got = crate::triage::compute_spec_sha256(&spec);
    if got != want {
        return Err(VerifyError::InvalidManifest(format!(
            "obligation {ob_id:?} spec_sha256 mismatch for {sp:?}: expected {want}, computed {got}"
        )));
    }
    if ob.proves_totality {
        if !spec.guarantees.totality_no_panic {
            return Err(VerifyError::InvalidManifest(format!(
                "obligation {ob_id:?} has proves_totality=true but spec {sp:?} has guarantees.totality_no_panic=false"
            )));
        }
        match &spec.domain {
            crate::triage::DomainSpec::Unrestricted => {
                if ob.domain_pred_name.is_some() {
                    return Err(VerifyError::InvalidManifest(format!(
                        "obligation {ob_id:?} declares domain_pred_name for unrestricted spec {sp:?}"
                    )));
                }
            }
            crate::triage::DomainSpec::Restricted {
                lean_domain_pred, ..
            } => {
                if lean_domain_pred.is_none()
                    || ob.domain_pred_name != *lean_domain_pred
                    || ob.domain_witness_theorem.is_none()
                {
                    return Err(VerifyError::InvalidManifest(format!(
                        "obligation {ob_id:?} restricted totality requires matching spec.domain.lean_domain_pred, domain_pred_name, and domain_witness_theorem"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Replay a `verify.toml` manifest inside a fresh disposable scratch directory
/// populated solely from one immutable snapshot of the declared inputs.
/// Refuses any `repo_root` outside `cfg.trusted_repo_roots` before touching
/// files or spawning subprocesses.
pub fn replay_manifest(
    manifest_path: &Path,
    repo_root: &Path,
    opts: &ReplayOptions,
    cfg: &ProveRsConfig,
) -> Result<VerificationReceipt> {
    replay_manifest_with_workers(manifest_path, repo_root, opts, cfg, None)
}

/// Replay with bounded negative-control workers. Callers without a host
/// slot retain the serial, uncached library behavior.
pub fn replay_manifest_with_workers(
    manifest_path: &Path,
    repo_root: &Path,
    opts: &ReplayOptions,
    cfg: &ProveRsConfig,
    workers: Option<ReplayWorkers<'_>>,
) -> Result<VerificationReceipt> {
    replay_profiled(
        manifest_path,
        repo_root,
        opts,
        cfg,
        workers,
        &mut ReplayProfile::default(),
    )
}

fn replay_profiled(
    manifest_path: &Path,
    repo_root: &Path,
    opts: &ReplayOptions,
    cfg: &ProveRsConfig,
    workers: Option<ReplayWorkers<'_>>,
    profile: &mut ReplayProfile,
) -> Result<VerificationReceipt> {
    let mut phase = Instant::now();
    let canon_root = validate_trusted_repo_root(repo_root, cfg)?;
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

    let (manifest, snapshot) = capture_snapshot(manifest_path, &canon_root)?;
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

    // Always bind the embedded ProofIndex helper whenever either compatibility
    // ProofIndex.lean or the engine-controlled audit driver is executed.
    let proof_index_helper_sha256 =
        if manifest.proof_index_helper == Some(true) || manifest.audit.is_some() {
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
    let lean_bin = resolve_toolchain_bin_checked("lean", "lean --version probe")?;
    let lean_probe = probe_tool(&lean_bin, &["--version"], Some(&work_dir));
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

    let shared_host = workers.as_ref().is_some_and(|w| w.slot.max_slots > 1);
    let lp = lean_path(&data_dir, &work_dir)?;
    profile.mark("setup", &mut phase);
    let generated_lean_files = if let Some(extract) = &manifest.rust_extract {
        let crate_name = manifest
            .effective_crate_name()
            .ok_or_else(|| VerifyError::InvalidManifest("missing crate_name".into()))?;
        run_charon(extract, &crate_name, &work_dir, charon_bin.as_deref().unwrap(), opts.timeout_secs)?;
        profile.mark("charon", &mut phase);
        run_aeneas(
            &work_dir,
            aeneas_bin.as_deref().unwrap(),
            &translation_args(&crate_name, shared_host),
            opts.timeout_secs,
        )?
    } else {
        Vec::new()
    };
    check_generated_integrity(&work_dir, &generated_lean_files)?;

    // When totality obligations are declared on a Rust extraction, capture
    // declaration-level LLBC provenance (canonical repo source file + reachable
    // implementation closure digest) so `derive_verified_precond_coverage` can
    // never credit a copied or alternate source file.
    let mut totality_provenance: BTreeMap<String, crate::rust_ir::TargetImplProvenance> =
        BTreeMap::new();
    let extract_effective_features: Vec<String> = manifest
        .rust_extract
        .as_ref()
        .map(|ex| {
            let mut f = ex.features.clone();
            f.sort();
            f.dedup();
            f
        })
        .unwrap_or_default();
    let has_totality_ob = manifest.obligations.iter().any(|ob| ob.proves_totality);
    if let (Some(_extract), true) = (&manifest.rust_extract, has_totality_ob) {
        let crate_name = manifest
            .effective_crate_name()
            .ok_or_else(|| VerifyError::InvalidManifest("missing crate_name".into()))?;
        let llbc_path = work_dir.join(format!("{crate_name}.llbc"));
        let llbc_bytes = read_bounded_file(&llbc_path, MAX_ARTIFACT_BYTES)?;
        let llbc_json: serde_json::Value = serde_json::from_slice(&llbc_bytes)?;
        let tmp_str = work_dir.display().to_string();
        let pp_out = require_success(
            run_bounded_command(
                opts.timeout_secs.min(60),
                charon_bin.as_deref().unwrap(),
                &[
                    "pretty-print".into(),
                    "--include-safety".into(),
                    "--hide-storage-statements".into(),
                    llbc_path.display().to_string(),
                ],
                &work_dir,
                &[("TMPDIR", &tmp_str)],
                MAX_OUTPUT_BYTES,
                "charon pretty-print",
            )?,
            "charon pretty-print",
        )?;
        let real_work_dir = match &manifest.work_subdir {
            Some(sub) => canon_root.join(sub),
            None => canon_root.clone(),
        };
        for ob in &manifest.obligations {
            if !ob.proves_totality {
                continue;
            }
            let sym_raw = ob.target_symbol.as_deref().ok_or_else(|| {
                VerifyError::AuditFailed(format!(
                    "totality obligation {:?} missing target_symbol",
                    ob.id
                ))
            })?;
            let norm_sym = sym_raw.replace('.', "::");
            let rel_sym = norm_sym
                .strip_prefix(&format!("{crate_name}::"))
                .unwrap_or(&norm_sym);
            let prov = crate::rust_ir::compute_llbc_target_provenance(
                &llbc_json,
                &pp_out.stdout,
                &real_work_dir,
                &canon_root,
                &crate_name,
                rel_sym,
            )
            .ok_or_else(|| {
                VerifyError::AuditFailed(format!(
                    "cannot derive LLBC implementation provenance for totality obligation {:?} ({sym_raw:?})",
                    ob.id
                ))
            })?;
            totality_provenance.insert(ob.id.clone(), prov);
        }
    }

    let extraction_snapshot_sha256 =
        compute_extraction_snapshot_sha256(&work_dir, &generated_lean_files)?;
    profile.mark("translation_and_provenance", &mut phase);
    // The embedded helper imports only Lean. Snapshot its output before any
    // handwritten module runs, then give each mutant its own private copy.
    // Explicit manifest modules (including user ProofIndex files) still run.
    let helper = if should_auto_compile_proof_index(&manifest) {
        require_success(
            run_lean_module(
                "ProofIndex", true, &work_dir, &lp, opts.timeout_secs, opts.memory_mib, false,
            )?,
            "lean ProofIndex",
        )?;
        if opts.run_negatives && !manifest.negatives.is_empty() {
            Some(read_bounded_file(&work_dir.join("ProofIndex.olean"), MAX_ARTIFACT_BYTES)?)
        } else {
            None
        }
    } else {
        None
    };
    profile.init_modules(&manifest, &snapshot, &generated_lean_files);
    let PositiveBuild {
        audit: audit_result,
        imports,
        partition,
        proofs,
    } = run_lean_and_audit(
        &manifest,
        &proofs::Context {
            work: &work_dir,
            lp: &lp,
            opts,
        },
        workers.as_ref(),
        snapshot.expected_index_bytes.as_deref(),
        &generated_lean_files,
        profile,
    )?;
    profile.mark("positive_lean_and_audit", &mut phase);
    let reuse_proofs = opts.reuse_proofs
        && opts.partition_generated
        && proofs
            .as_ref()
            .zip(imports.as_ref())
            .is_some_and(|(p, g)| p.agrees(g));
    let (audit_lean_ver, claims, claim_axioms_union) = match audit_result {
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

    let mut axioms_set: BTreeSet<String> = claim_axioms_union.into_iter().collect();
    for ax in &snapshot.comparator_axioms {
        axioms_set.insert(ax.clone());
    }
    let axioms_union: Vec<String> = axioms_set.into_iter().collect();

    let comparator_report = if let (Some(comp), Some(comp_norm)) =
        (&manifest.comparator, &snapshot.comparator_norm)
    {
        let scratch_cfg = build.path().join(comp_norm);
        let comp_cwd = scratch_cfg.parent().unwrap_or(build.path());
        // Verify effective Lean version inside the comparator working directory as well.
        let comp_lean_bin = resolve_toolchain_bin_checked("lean", "lean --version probe (comparator)")?;
        let comp_lean_probe = probe_tool(&comp_lean_bin, &["--version"], Some(comp_cwd));
        if !comp_lean_probe.present || comp_lean_probe.version.is_none() {
            return Err(VerifyError::Toolchain(format!(
                "lean --version failed inside comparator directory: {:?}",
                comp_lean_probe.error
            )));
        }
        let comp_lean_ver = parse_lean_version_output(comp_lean_probe.version.as_deref().unwrap())
            .ok_or_else(|| {
                VerifyError::Toolchain(format!(
                    "cannot parse comparator Lean version from {:?}",
                    comp_lean_probe.version
                ))
            })?;
        if let Some(ref want) = expected_lean_ver {
            if &comp_lean_ver != want {
                return Err(VerifyError::Toolchain(format!(
                    "comparator Lean version {comp_lean_ver:?} does not match pinned toolchain_file {pinned_toolchain_file:?} (expected {want:?})"
                )));
            }
        }
        let mut args = vec!["comparator".to_string()];
        if comp.paranoid {
            args.push("--paranoid".to_string());
        }
        args.push(format!("--config={}", scratch_cfg.display()));
        let tmp_str = comp_cwd.display().to_string();
        let lake_bin = resolve_toolchain_bin_checked("lake", "lake comparator")?;
        let out = run_bounded_command(
            opts.timeout_secs,
            &lake_bin,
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
    profile.mark("comparator_and_checks", &mut phase);
    let negatives_checked = if opts.run_negatives { negatives_declared } else { 0 };
    if negatives_checked != 0 {
        // Resolve Lake's search path once per replay, never across MCP calls.
        let backend = lp.strip_prefix(&format!("{}:", work_dir.display())).unwrap();
        let refresh = workers.as_ref().is_some_and(|w| w.refresh);
        let memo = workers.as_ref().filter(|w| w.memoize).and_then(|w| {
            let Some(stamp) = memo::toolchain_stamp(&lean_bin, &work_dir, backend) else {
                eprintln!("cannot fingerprint Lean libraries, running uncached");
                return None;
            };
            // Each control depends on the shared manifest settings and its
            // own full mutation. Editing a sibling should not evict its peers.
            let mut shared = manifest.clone();
            shared.negatives.clear();
            let policy = match &partition {
                Some(p) if p.named() => format!(
                    "{REPLAY_POLICY_VERSION}/{}/proof-imports@1/{}/{reuse_proofs}",
                    partition::VERSION,
                    opts.partition_generated
                ),
                Some(_) => format!("{REPLAY_POLICY_VERSION}/{}", partition::VERSION),
                None => REPLAY_POLICY_VERSION.to_string(),
            };
            memo::Memo::new(
                w.slot.lock_path.parent().unwrap(),
                (
                    policy,
                    &canon_root,
                    &snapshot.manifest_rel,
                    &shared,
                    &snapshot.source_shas,
                    &extraction_snapshot_sha256,
                    &proof_index_helper_sha256,
                    (&lean_probe, stamp, build_sanitized_env(&[])),
                    backend,
                    DEFAULT_AENEAS_PIN,
                    &charon_version,
                    &aeneas_version,
                    opts.memory_mib,
                    opts.timeout_secs,
                ),
            ).map_err(|e| eprintln!("cannot open replay cache, running uncached: {e}")).ok()
        });
        // The pinned Aeneas runs on the validated LLBC. Hash the executable
        // once per replay. Without this fingerprint always translate afresh.
        let translator = memo.as_ref().and_then(|_| {
            let bytes = read_bounded_file(aeneas_bin.as_deref()?, MAX_ARTIFACT_BYTES).ok()?;
            Some(sha256_hex(&bytes))
        });
        let hits = std::sync::atomic::AtomicUsize::new(0);
        let traces = std::sync::atomic::AtomicUsize::new(0);
        let deferred = std::sync::atomic::AtomicUsize::new(0);
        let generated = generated_lean_module_names(&generated_lean_files);
        workers::run(workers.as_ref(), negatives_checked, |index| {
            let neg = &manifest.negatives[index];
            let mut_build = tempfile::Builder::new()
                .prefix("brain-verify-neg-")
                .tempdir_in(&parent)?;
            let mut_work = work_dir_for(mut_build.path(), &manifest);
            materialize_snapshot(&snapshot, &manifest, mut_build.path(), &mut_work)?;

            let target = mut_build.path().join(&neg.file);
            let content_bytes =
                read_bounded_file(&target, MAX_SOURCE_INPUT_BYTES).map_err(|e| {
                    VerifyError::NegativeMismatch {
                        name: neg.name.clone(),
                        detail: format!("cannot read {:?}: {e}", neg.file),
                    }
                })?;
            let content = String::from_utf8(content_bytes).map_err(|e| {
                VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: format!("file {:?} is not UTF-8: {e}", neg.file),
                }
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
            // Mutant-expanded bytes are new elaboration inputs: a `replace`
            // text could introduce a kernel-bypass token post-capture.
            // Mutant-generated modules are scanned after re-extraction
            // below: only `.lean`/`.toml` mutant targets are scanned here,
            // so Rust-mutant extraction outputs need their own pass.
            let is_code = neg
                .file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lean") || e.eq_ignore_ascii_case("toml"));
            if is_code {
                for token in KERNEL_BYPASS_TOKENS {
                    if crate::integrity_kernel::contains_token(
                        mutated.as_bytes(),
                        token,
                    ) {
                        return Err(VerifyError::NegativeMismatch {
                            name: neg.name.clone(),
                            detail: format!(
                                "mutant introduces kernel-bypass token {:?} in {:?}",
                                String::from_utf8_lossy(token),
                                neg.file
                            ),
                        });
                    }
                }
            }
            fs::write(&target, mutated)?;

            let is_rs = neg
                .file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"));
            let mut trace = None;
            let mut plan = imports
                .as_ref()
                .filter(|_| is_rs)
                .and_then(|g| g.plan(&manifest, &generated, neg));
            let mut_gen_files = if is_rs {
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
                let failed = |err| VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: format!("extraction failed before Lean could reject the mutant: {err}"),
                };
                let llbc = run_charon(
                    extract, &crate_name, &mut_work, charon_bin.as_deref().unwrap(), opts.timeout_secs,
                ).map_err(failed)?;
                let args = translation_args(&crate_name, shared_host);
                if let (Some(memo), Some(binary)) = (&memo, &translator) {
                    let key = memo.translation(neg, binary, &args, &llbc, &generated_lean_files)?;
                    if refresh {
                        if let Some(digest) = key.translated_digest() {
                            memo.entry(neg, Some(digest))?.invalidate()?;
                        }
                        key.invalidate()?;
                    } else if let Some(digest) = key.translated_digest() {
                        let entry = memo.entry(neg, Some(digest))?;
                        if entry.matches(&manifest, neg, &generated, plan.as_ref()) {
                            traces.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            return Ok(());
                        }
                    }
                    trace = Some(key);
                }
                drop(llbc);
                run_aeneas(&mut_work, aeneas_bin.as_deref().unwrap(), &args, opts.timeout_secs)
                    .map_err(failed)?
            } else {
                for gen_file in &generated_lean_files {
                    fs::copy(work_dir.join(gen_file), mut_work.join(gen_file))?;
                }
                generated_lean_files.clone()
            };
            check_generated_integrity(&mut_work, &mut_gen_files).map_err(|e| {
                VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: format!("mutant-generated Lean failed kernel-integrity scan: {e}"),
                }
            })?;
            let mut_gen_mods = generated_lean_module_names(&mut_gen_files);
            if partition.is_some() && generated_lean_files != mut_gen_files {
                return Err(VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: "generated file set changed during partitioned replay".into(),
                });
            }
            if generated != mut_gen_mods {
                plan = None;
            }

            // Record a digest only after scanning the actual output. If a mutant
            // changes the module set, we cannot reapply the generated-module
            // exclusion from the baseline and must run Aeneas on every replay.
            let mut pending_trace = None;
            let entry = if let Some(memo) = memo.as_ref().filter(|_| target != mut_work.join("lean-toolchain")) {
                let digest = compute_extraction_snapshot_sha256(&mut_work, &mut_gen_files)?;
                let entry = memo.entry(neg, digest.clone())?;
                if generated_lean_files == mut_gen_files {
                    pending_trace = trace.zip(digest);
                }
                if refresh {
                    entry.invalidate()?;
                } else if entry.matches(&manifest, neg, &mut_gen_mods, plan.as_ref()) {
                    memo::publish_trace(pending_trace);
                    hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return Ok(());
                }
                Some(entry)
            } else {
                None
            };
            let mut rejection = None;
            let mut partition_origins = None;
            let mut clean = BTreeSet::new();
            let target_owner = imports.as_ref().and_then(|g| g.owner(neg));
            let mut_lp = format!("{}:{backend}", mut_work.display());
            let mut caught_output: Option<(Vec<String>, String)> = None;

            if let Some(bytes) = &helper {
                if target == mut_work.join("lean-toolchain") {
                    let out = run_lean_module(
                        "ProofIndex", true, &mut_work, &mut_lp, opts.timeout_secs, opts.memory_mib, false,
                    )?;
                    require_success(out, "mutant ProofIndex helper")?;
                } else {
                    fs::write(mut_work.join("ProofIndex.olean"), bytes)?;
                }
            }

            for step in 0..manifest.lean_modules.len() {
                let idx = plan.as_ref().map_or(step, |p| p.order[step]);
                let module = &manifest.lean_modules[idx];
                if let Some(p) = partition.as_ref().filter(|p| p.root() == module.name) {
                    clean = p.mutant(&mut_work, &mut_lp, opts, profile).map_err(|e| {
                        VerifyError::NegativeMismatch {
                            name: neg.name.clone(),
                            detail: format!("generated module failed before proof checking: {e}"),
                        }
                    })?;
                    partition_origins = Some(p.origins());
                    continue;
                }
                let start = Instant::now();
                let out = if let Some(graph) = &proofs {
                    let allow = reuse_proofs && target_owner.is_some_and(|owner| idx != owner);
                    let ctx = proofs::Context {
                        work: &mut_work,
                        lp: &mut_lp,
                        opts,
                    };
                    let Some(out) = graph.mutant(
                        &module.name,
                        &ctx,
                        &mut clean,
                        allow,
                        &profile.modules[&module.name],
                    )?
                    else {
                        continue;
                    };
                    out
                } else {
                    run_lean_module(
                        &module.name,
                        module.emit_olean,
                        &mut_work,
                        &mut_lp,
                        opts.timeout_secs,
                        opts.memory_mib,
                        true,
                    )?
                };
                if let Some(timing) = profile.modules.get(&module.name) {
                    timing.negative(start.elapsed(), !out.success);
                }
                if entry.is_some() && !out.success {
                    rejection = Some(memo::Rejection {
                        module: module.name.clone(),
                        outcome: out.clone(),
                    });
                }
                if let Some(output) = evaluate_negative_module_step(
                    &neg.name,
                    &module.name,
                    &mut_gen_mods,
                    out,
                    neg.expect_substring.as_deref(),
                    Some(&manifest.obligations),
                )? {
                    if let Some(plan) = &plan {
                        plan.validate(neg, idx, &output.0)?;
                        deferred.fetch_add(
                            idx.saturating_sub(step),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    caught_output = Some(output);
                    break;
                }
            }

            if caught_output.is_none() {
                // Only run the authoritative engine audit driver in negative
                // controls so compatibility-only audit.module failures cannot
                // earn negative-control credit.
                if let (Some(audit), Some(expected)) =
                    (&manifest.audit, snapshot.expected_index_bytes.as_deref())
                {
                    let drv_out = run_engine_audit_driver(
                        &manifest,
                        &mut_work,
                        &mut_lp,
                        opts,
                        expected,
                        partition_origins.as_deref().unwrap_or(&mut_gen_files),
                        false,
                    )?;
                    if let Some(output) = classify_negative_lean_outcome(
                        &neg.name,
                        "lean __brain_verify_audit",
                        &drv_out,
                        neg.expect_substring.as_deref(),
                    )? {
                        caught_output = Some(output);
                    } else {
                        match audit_claims_and_compare(&drv_out.stdout, audit, expected) {
                            Ok(_) => {}
                            Err(AuditError::Malformed(msg)) => {
                                return Err(VerifyError::NegativeMismatch {
                                    name: neg.name.clone(),
                                    detail: format!(
                                        "inconclusive malformed audit output during mutant check: {msg}"
                                    ),
                                });
                            }
                            Err(AuditError::SemanticMismatch { records, detail }) => {
                                caught_output = Some((
                                    records,
                                    format!(
                                        "{}\n{}\n{detail}",
                                        drv_out.stdout, drv_out.stderr
                                    ),
                                ));
                            }
                        }
                    }
                }
            }

            match caught_output {
                Some((search_records, raw_output)) => {
                    if let Some(expected_sub) = &neg.expect_substring {
                        check_negative_expectation(
                            &search_records,
                            &raw_output,
                            expected_sub,
                            &neg.name,
                        )?;
                    }
                    if let (Some(entry), Some(rejection)) = (entry, rejection) {
                        if let Err(e) = entry.store(&rejection) {
                            eprintln!("cannot save negative-control diagnostics: {e}");
                        } else {
                            memo::publish_trace(pending_trace);
                        }
                    }
                    Ok(())
                }
                None => Err(VerifyError::NegativeSurvived {
                    name: neg.name.clone(),
                    file: neg.file.display().to_string(),
                }),
            }
        })?;
        profile.deferred_module_builds = deferred.into_inner();
        if memo.is_some() {
            profile.diagnostic_hits = hits.into_inner();
            profile.translation_hits = traces.into_inner();
            eprintln!(
                "reused {}/{} negative-control diagnostics, including {} Aeneas translations",
                profile.diagnostic_hits, negatives_checked, profile.translation_hits
            );
        }
    }

    profile.mark("negatives", &mut phase);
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

    // Construct verified_obligations EXCLUSIVELY after the engine audit driver
    // executed and matched expected_index (never when [audit] is omitted).
    let verified_obligations: Vec<VerifiedObligation> = if manifest.audit.is_some() && !claims.is_empty() {
        manifest
            .obligations
            .iter()
            .map(|ob| {
                let prop_sha = snapshot
                    .source_shas
                    .get(&format!(
                        "{}{}.lean",
                        manifest
                            .work_subdir
                            .as_ref()
                            .map(|s| format!("{}/", s.display()))
                            .unwrap_or_default(),
                        ob.expected_prop_module
                    ))
                    .cloned()
                    .unwrap_or_default();
                let spec_path = ob
                    .spec_path
                    .as_deref()
                    .and_then(|p| validate_rel_path(p, "obligations.spec_path").ok());
                let (eff_feats, decl_src, impl_dig) = if ob.proves_totality {
                    let prov = totality_provenance.get(&ob.id);
                    (
                        extract_effective_features.clone(),
                        prov.map(|p| p.decl_source_file.clone()),
                        prov.map(|p| p.impl_digest.clone()),
                    )
                } else {
                    (Vec::new(), None, None)
                };
                VerifiedObligation {
                    id: ob.id.clone(),
                    obligation_kind: ob.obligation_kind,
                    target_symbol: ob.target_symbol.clone(),
                    spec_path,
                    spec_sha256: ob.spec_sha256.clone(),
                    totality_verified: ob.proves_totality,
                    domain_pred_name: ob.domain_pred_name.clone(),
                    effective_features: eff_feats,
                    decl_source_file: decl_src,
                    impl_digest: impl_dig,
                    expected_prop_module: ob.expected_prop_module.clone(),
                    expected_prop_name: ob.expected_prop_name.clone(),
                    expected_prop_sha256: prop_sha,
                    submitted_theorem: ob.submitted_theorem.clone(),
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    let obligation_digest = compute_obligation_digest(
        &snapshot.manifest_sha256,
        &snapshot.source_shas,
        &claims,
        &axioms_union,
        proof_index_helper_sha256.as_deref(),
        expected_index_sha256.as_deref(),
        extraction_snapshot_sha256.as_deref(),
        &verified_obligations,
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
        extraction_snapshot_sha256,
        verified_obligations,
        obligation_digest,
        claims,
        axioms_union,
        negatives_declared,
        negatives_checked,
        negatives_passed: negatives_checked,
        comparator: comparator_report,
        verdict: verdict.to_string(),
        receipt_sha256: String::new(),
    };
    receipt.receipt_sha256 = compute_receipt_sha256(&receipt);
    profile.mark("receipt", &mut phase);
    Ok(receipt)
}

/// Hex characters of `receipt_sha256` carried by a proof reference.
const PROOF_SHA_PREFIX_LEN: usize = 12;

/// Why a receipt's claims cannot be cited as evidence, if they cannot.
/// Citing needs a `proved` verdict and a run of every declared negative
/// control with all of them rejected.
fn evidence_withheld(receipt: &VerificationReceipt) -> Option<String> {
    let declared = receipt.negatives_declared;
    let checked = receipt.negatives_checked;
    let passed = receipt.negatives_passed;
    if receipt.verdict != "proved" {
        Some(format!("verdict is {:?}, not \"proved\"", receipt.verdict))
    } else if checked != declared {
        Some(format!("{checked} of {declared} negative controls ran"))
    } else if passed != declared {
        Some(format!("{passed} of {declared} negative controls passed"))
    } else if receipt.claims.is_empty() {
        Some("the receipt has no audited claims".into())
    } else {
        None
    }
}

/// The replay result shown to CLI and MCP callers: the receipt plus
/// `proof_evidence_refs`, one per claim. When the claims cannot be cited the
/// list is empty and `proof_evidence_withheld` gives the reason. `format_ref`
/// takes the manifest path, theorem name and receipt hash prefix.
pub fn receipt_with_proof_evidence(
    receipt: &VerificationReceipt,
    format_ref: impl Fn(&str, &str, &str) -> std::result::Result<String, String>,
) -> std::result::Result<Value, String> {
    let mut out = serde_json::to_value(receipt).map_err(|e| e.to_string())?;
    let mut refs = Vec::new();
    match evidence_withheld(receipt) {
        Some(reason) => out["proof_evidence_withheld"] = reason.into(),
        None => {
            let sha = &receipt.receipt_sha256;
            let prefix = &sha[..sha.len().min(PROOF_SHA_PREFIX_LEN)];
            for claim in &receipt.claims {
                refs.push(format_ref(
                    &receipt.manifest_path,
                    &claim.theorem,
                    prefix,
                )?);
            }
        }
    }
    out["proof_evidence_refs"] = refs.into();
    Ok(out)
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

        // Reconcile proof_index_helper binding whenever either compatibility
        // ProofIndex.lean or the engine-controlled audit driver runs.
        let want_helper_sha = if m.proof_index_helper == Some(true) || m.audit.is_some() {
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

        // Reconcile comparator binding and capture its validated permitted_axioms.
        let mut disk_comparator_axioms = Vec::new();
        match &m.comparator {
            Some(comp) => match validate_rel_path(&comp.config, "comparator.config") {
                Ok(cfg_norm) => {
                    let comp_ok = match live_bytes_by_path
                        .get(&cfg_norm)
                        .map(|bytes| validate_comparator_config_bytes(bytes))
                    {
                        Some(Ok(axioms)) => {
                            disk_comparator_axioms = axioms;
                            receipt.comparator.as_ref().is_some_and(|rep| {
                                rep.config == cfg_norm
                                    && rep.paranoid == comp.paranoid
                                    && rep.exit_code == 0
                            })
                        }
                        _ => false,
                    };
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

        // Reconcile verified_obligations binding against live manifest@2 and claims.
        let claim_theorems: BTreeSet<&str> = receipt
            .claims
            .iter()
            .map(|c| c.theorem.as_str())
            .collect();
        let ob_theorems: BTreeSet<&str> = receipt
            .verified_obligations
            .iter()
            .map(|o| o.submitted_theorem.as_str())
            .collect();
        if receipt.verified_obligations.is_empty() != m.audit.is_none()
            || receipt.verified_obligations.len() != m.obligations.len()
            || claim_theorems != ob_theorems
        {
            bindings_ok = false;
        } else {
            let prefix = m
                .work_subdir
                .as_ref()
                .map(|s| format!("{}/", s.display()))
                .unwrap_or_default();
            for (rec_ob, disk_ob) in receipt.verified_obligations.iter().zip(m.obligations.iter()) {
                let want_prop_sha = receipt
                    .source_shas
                    .get(&format!("{prefix}{}.lean", disk_ob.expected_prop_module))
                    .cloned()
                    .unwrap_or_default();
                let disk_spec_path = disk_ob
                    .spec_path
                    .as_deref()
                    .and_then(|p| validate_rel_path(p, "obligations.spec_path").ok());
                let spec_ok = match &disk_spec_path {
                    Some(norm) => verify_obligation_spec_binding(
                        disk_ob,
                        live_bytes_by_path.get(norm).map(Vec::as_slice),
                    )
                    .is_ok(),
                    None => !disk_ob.proves_totality,
                };
                let want_feats: Vec<String> = if disk_ob.proves_totality {
                    let mut f = m
                        .rust_extract
                        .as_ref()
                        .map(|ex| ex.features.clone())
                        .unwrap_or_default();
                    f.sort();
                    f.dedup();
                    f
                } else {
                    Vec::new()
                };
                let prov_ok = if disk_ob.proves_totality {
                    rec_ob.decl_source_file.is_some()
                        && rec_ob.impl_digest.is_some()
                        && rec_ob.effective_features == want_feats
                } else {
                    rec_ob.effective_features.is_empty()
                };
                if !spec_ok
                    || !prov_ok
                    || rec_ob.id != disk_ob.id
                    || rec_ob.obligation_kind != disk_ob.obligation_kind
                    || rec_ob.target_symbol != disk_ob.target_symbol
                    || rec_ob.spec_path != disk_spec_path
                    || rec_ob.spec_sha256 != disk_ob.spec_sha256
                    || rec_ob.totality_verified != disk_ob.proves_totality
                    || rec_ob.domain_pred_name != disk_ob.domain_pred_name
                    || rec_ob.expected_prop_module != disk_ob.expected_prop_module
                    || rec_ob.expected_prop_name != disk_ob.expected_prop_name
                    || rec_ob.expected_prop_sha256 != want_prop_sha
                    || rec_ob.submitted_theorem != disk_ob.submitted_theorem
                {
                    bindings_ok = false;
                    break;
                }
            }
        }

        // Reconstruct expected axioms_union consistently: audited claims use
        // audit.allowed_axioms, comparator uses permitted_axioms (both subsets
        // of STANDARD_AXIOMS), and axioms_union equals their exact union.
        let expected_union = reconstruct_axioms_union(&receipt.claims, &disk_comparator_axioms);
        if receipt.axioms_union != expected_union {
            bindings_ok = false;
        }
    }

    let expected_obligation = compute_obligation_digest(
        &receipt.manifest_sha256,
        &receipt.source_shas,
        &receipt.claims,
        &receipt.axioms_union,
        receipt.proof_index_helper_sha256.as_deref(),
        receipt.expected_index_sha256.as_deref(),
        receipt.extraction_snapshot_sha256.as_deref(),
        &receipt.verified_obligations,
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
    let audit_allowed: Option<BTreeSet<&str>> = disk_manifest
        .as_ref()
        .and_then(|m| m.audit.as_ref())
        .map(|a| a.allowed_axioms.iter().map(String::as_str).collect());
    let claims_axioms_ok = receipt.claims.iter().all(|c| {
        c.axioms.iter().all(|ax| {
            STANDARD_AXIOMS.contains(&ax.as_str())
                && audit_allowed
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(ax.as_str()))
        })
    });
    let standard_axioms_only = claims_axioms_ok
        && receipt
            .axioms_union
            .iter()
            .all(|ax| STANDARD_AXIOMS.contains(&ax.as_str()));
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
    fn audit_rejects_native_bv_decide_axiom() {
        // Item D (bv gating): a claim depending on a `bv_decide` native
        // auxiliary axiom (emitted per-theorem as
        // `<t>._native.bv_decide.ax_<i>_<j>` when the tactic falls back to
        // the native solver) must be rejected: it sits outside
        // STANDARD_AXIOMS, so a successful tactic invocation can still
        // yield an un-replayable theorem. Native-dependent imported
        // lemmas stay rejected here.
        let stdout = r#"{"lean": "4.36.0", "claims": [{"theorem": "t",
            "statement": "p", "axioms": ["propext", "t._native.bv_decide.ax_1_5"],
            "directSelectedDependencies": []}]}"#;
        let spec = AuditSpec {
            module: "Audit".to_string(),
            expected_index: PathBuf::from("index.json"),
            allowed_axioms: STANDARD_AXIOMS.iter().map(|s| s.to_string()).collect(),
        };
        match audit_claims_and_compare(stdout, &spec, stdout.as_bytes()) {
            Err(AuditError::SemanticMismatch { detail: msg, .. }) => {
                assert!(
                    msg.contains("non-standard axiom")
                        && msg.contains("t._native.bv_decide.ax_1_5"),
                    "{msg}"
                );
            }
            other => panic!("native axiom was not rejected: ok={}", other.is_ok()),
        }
    }

    #[test]
    fn search_toolchain_bin_prefers_path_then_home_dirs() {
        // Item H: the search core is pure (explicit PATH/HOME) so tests
        // never mutate process env.
        use std::ffi::OsStr;
        let root = tempfile::tempdir().unwrap();
        let path_dir = root.path().join("pathbin");
        let home_local = root.path().join("home/.local/bin");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&home_local).unwrap();
        std::fs::write(path_dir.join("wbin"), b"x").unwrap();
        std::fs::write(home_local.join("hbin"), b"x").unwrap();
        let home = root.path().join("home");

        let (hit, searched) = search_toolchain_bin(
            "wbin",
            Some(OsStr::new(&path_dir)),
            Some(&home),
            root.path(),
        );
        let want_wbin = std::fs::canonicalize(path_dir.join("wbin")).unwrap();
        assert_eq!(hit, Some(want_wbin));
        assert!(searched.iter().any(|d| d.contains("pathbin")));

        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let (hit, searched) =
            search_toolchain_bin("hbin", Some(OsStr::new(&empty)), Some(&home), root.path());
        let want_hbin = std::fs::canonicalize(home_local.join("hbin")).unwrap();
        assert_eq!(hit, Some(want_hbin));
        assert!(searched.iter().any(|d| d.contains(".local/bin")));
        // Hits are canonicalized: a relative PATH entry must still resolve
        // to an absolute path that survives the child's cwd change.
        assert!(hit.as_ref().is_some_and(|p| p.is_absolute()));

        let (hit, searched) =
            search_toolchain_bin("missing", Some(OsStr::new(&empty)), Some(&home), root.path());
        assert_eq!(hit, None);
        assert!(searched.len() >= 4, "searched dirs: {searched:?}");

        let (hit, searched) = search_toolchain_bin("missing", None, None, root.path());
        assert_eq!(hit, None);
        assert!(searched.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn search_toolchain_bin_resolves_relative_path_and_preserves_proxy_basename() {
        // Review hardening (T2-M2): relative PATH entries resolve against
        // the caller's directory into absolute hits, and a symlinked
        // multicall proxy (elan-style argv[0] dispatch) keeps its invoked
        // basename — dereferencing the final component would change which
        // tool the proxy dispatches to.
        use std::ffi::OsStr;
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let bindir = root.path().join("bindir");
        let otherdir = root.path().join("otherdir");
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::create_dir_all(&otherdir).unwrap();
        // Proxy target in a FOREIGN directory: resolving the final
        // component would strand the hit where no `lean` entry exists.
        let real = otherdir.join("real-proxy");
        std::fs::write(&real, "#!/bin/sh\necho \"argv0=$(basename \"$0\")\"\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&real, bindir.join("lean")).unwrap();

        // Relative PATH entry + explicit cwd: absolute hit, basename kept.
        let (hit, _) = search_toolchain_bin(
            "lean",
            Some(OsStr::new("bindir")),
            None,
            root.path(),
        );
        let hit = hit.expect("relative PATH entry must resolve");
        assert!(hit.is_absolute(), "{hit:?}");
        assert_eq!(hit.file_name().unwrap(), "lean");
        assert_ne!(hit.file_name().unwrap(), "real-proxy");

        // Spawned from an unrelated cwd, the proxy still dispatches on the
        // invoked basename.
        let elsewhere = tempfile::tempdir().unwrap();
        let out = run_bounded_command(
            10,
            &hit,
            &[],
            elsewhere.path(),
            &[],
            MAX_OUTPUT_BYTES,
            "proxy dispatch probe",
        )
        .unwrap();
        assert!(out.success, "{out:?}");
        assert_eq!(out.stdout.trim(), "argv0=lean");
    }

    #[test]
    fn missing_backend_error_names_binary_step_and_dirs() {
        // Item H: a missing backend must fail with step context, never a
        // bare spawn ENOENT.
        let err = missing_backend_error("lake", "lake comparator", &["/a".into(), "/b".into()]);
        let msg = err.to_string();
        assert!(msg.contains("`lake`"), "{msg}");
        assert!(msg.contains("lake comparator"), "{msg}");
        assert!(msg.contains("/a, /b"), "{msg}");
        let err = missing_backend_error("lean", "lean M", &[]);
        assert!(
            err.to_string().contains("PATH and HOME are both unset"),
            "{err}"
        );
    }

    #[test]
    fn require_success_reports_step_exit_and_streams() {
        // Item H: nonzero exits carry the step, exit code, and both
        // captured streams.
        let out = CmdOutcome {
            success: false,
            exit_code: 3,
            timed_out: false,
            killed_by_signal: false,
            stdout: "out-words".into(),
            stderr: "err-words".into(),
            stdout_truncated: false,
            stderr_truncated: false,
            pipes_open: false,
        };
        match require_success(out, "lake comparator") {
            Err(VerifyError::CommandFailed { step, detail }) => {
                assert_eq!(step, "lake comparator");
                assert!(detail.contains("exit 3"), "{detail}");
                assert!(detail.contains("out-words"), "{detail}");
                assert!(detail.contains("err-words"), "{detail}");
            }
            other => panic!("expected CommandFailed, got {other:?}"),
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_command_forwards_argv_and_sanitized_env() {
        // Item H: argv-only forwarding plus the sanitized env allowlist —
        // explicit extras arrive, ambient secrets never do (even when set
        // in the ambient test environment).
        let tmp = tempfile::tempdir().unwrap();
        let echo = run_bounded_command(
            10,
            Path::new("/bin/echo"),
            &["hello".to_string(), "world".to_string()],
            tmp.path(),
            &[("BRAIN_VERIFY_PROBE_VAR", "probe-value-123")],
            MAX_OUTPUT_BYTES,
            "echo probe",
        )
        .unwrap();
        assert!(echo.success, "{echo:?}");
        assert_eq!(echo.stdout, "hello world\n");

        let printenv = run_bounded_command(
            10,
            Path::new("/usr/bin/printenv"),
            &["BRAIN_VERIFY_PROBE_VAR".to_string()],
            tmp.path(),
            &[("BRAIN_VERIFY_PROBE_VAR", "probe-value-123")],
            MAX_OUTPUT_BYTES,
            "printenv probe",
        )
        .unwrap();
        assert!(printenv.success, "{printenv:?}");
        assert_eq!(printenv.stdout.trim(), "probe-value-123");

        let secret = run_bounded_command(
            10,
            Path::new("/usr/bin/printenv"),
            &["GEMINI_API_KEY".to_string()],
            tmp.path(),
            &[],
            MAX_OUTPUT_BYTES,
            "printenv secret probe",
        )
        .unwrap();
        assert!(
            !secret.success,
            "ambient GEMINI_API_KEY must not reach the child: {secret:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_failure_carries_step_program_and_cwd() {
        // Review hardening (M2): a vanished binary, relative hit, or
        // missing script interpreter must fail with step context, never a
        // bare I/O error.
        let tmp = tempfile::tempdir().unwrap();
        let err = run_bounded_command(
            10,
            Path::new("/nonexistent-dir-7f3a/no-such-binary"),
            &[],
            tmp.path(),
            &[],
            MAX_OUTPUT_BYTES,
            "vanished backend probe",
        )
        .unwrap_err();
        match err {
            VerifyError::CommandFailed { step, detail } => {
                assert_eq!(step, "vanished backend probe");
                assert!(detail.contains("no-such-binary"), "{detail}");
                assert!(detail.contains(&tmp.path().display().to_string()), "{detail}");
            }
            other => panic!("expected CommandFailed, got {other:?}"),
        }
    }

    #[test]
    fn generated_integrity_scan_rejects_bypass_tokens() {
        // Review hardening (M1): generated Lean is elaborated, so it is
        // scanned like handwritten sources in both baseline and mutant
        // paths; only the translation itself is trusted to the pin.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Kernels.lean"), "def x : Nat := 1\n").unwrap();
        assert!(check_generated_integrity(dir.path(), &["Kernels.lean".to_string()]).is_ok());
        std::fs::write(
            dir.path().join("Kernels.lean"),
            "set_option debug.skipKernelTC true in\ndef x : Nat := 1\n",
        )
        .unwrap();
        match check_generated_integrity(dir.path(), &["Kernels.lean".to_string()]) {
            Err(VerifyError::KernelIntegrityViolation { path, token }) => {
                assert_eq!(path, "Kernels.lean");
                assert_eq!(token, "skipKernelTC");
            }
            other => panic!("expected KernelIntegrityViolation, got {other:?}"),
        }
    }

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
        let mk = |success, exit_code, timed_out, pipes_open, stdout_truncated, stdout: &str| {
            CmdOutcome {
                success,
                exit_code,
                timed_out,
                killed_by_signal: timed_out,
                stdout: stdout.into(),
                stderr: String::new(),
                stdout_truncated,
                stderr_truncated: false,
                pipes_open,
            }
        };
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(true, 0, false, false, false, ""), None)
            .unwrap()
            .is_none());
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 1, false, false, false, "M.lean:3:2: error: unsolved goals\n  ⊢ True"), None)
            .unwrap()
            .is_some());
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 1, false, false, false, "M.lean:3:2: error: Type mismatch\n  Nat\nhas type\n  Type\nbut is expected to have type\n  String"), None)
            .unwrap()
            .is_some());
        // Item E: a completed `decide` refutation is an affirmative proof
        // rejection (observed from the length-arm mutant of `bytes_equal`).
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 1, false, false, false, "M.lean:101:44: error: Tactic `decide` proved that the proposition\n  ¬True\nis false\n"), None)
            .unwrap()
            .is_some());
        // Review hardening: `#eval` output can forge the bare phrase, so a
        // parser-only failure carrying it MUST be inconclusive, and a
        // genuine refutation mixed with a parser error MUST veto rather
        // than earn credit. Both outputs reproduced verbatim via
        // `lean --stdin` on 4.36.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "\"proved that the proposition\"\n<stdin>:3:14: error: unexpected end of input\n"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "<stdin>:1:22: error: Tactic `decide` proved that the proposition\n  False\nis false\n<stdin>:2:14: error: unexpected end of input\n"),
            None
        )
        .is_err());
        // Review hardening (T2-H2): diagnostics classify per error record.
        // `#eval` output is not an error record, so a forged phrase plus a
        // malformed literal earns nothing; a genuine refutation mixed with
        // an unrecognized error is inconclusive; multiple recognized proof
        // errors still earn credit. Verbatim `lean --stdin` 4.36 outputs.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "\"Tactic `decide` proved that the proposition\"\n<stdin>:2:11: error: unexpected character\n"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "<stdin>:1:24: error: Tactic `decide` proved that the proposition\n  0 = 1\nis false\n<stdin>:2:11: error: unexpected character\n"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:1: error: unsolved goals\n  ⊢ True\nM.lean:5:1: error: Type mismatch\n  Nat\nhas type\n  Nat\nbut is expected to have type\n  String\n"),
            None
        )
        .unwrap()
        .is_some());
        // A mutant that changes an extracted definition's shape breaks the
        // proof's applications against it: the full `Function expected at
        // … but this term has type …` shape is a genuine elaboration
        // rejection (observed from the `integrity-init-matches-false`
        // cascade), while a bare program exception carrying the short
        // phrase is not (review turn 4).
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:47:4: error: Function expected at\n  f a b\nbut this term has type\n  Result Unit\n"),
            None
        )
        .unwrap()
        .is_some());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:3:0: error: Function expected\n"),
            None
        )
        .is_err());
        // Likewise the decide refutation requires its terminal false
        // result; the bare tactic phrase alone (e.g. an `IO.userError`
        // carrying it) is inconclusive.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:3:0: error: Tactic `decide` proved that the proposition\n"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 124, true, false, false, ""), None).is_err());
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 1, true, true, false, ""), None).is_err());
        assert!(classify_negative_lean_outcome("m", "lean M", &mk(false, 1, false, false, true, "error: unsolved goals"), None).is_err());
        // Lean 4.36 exit code 1 resource/import/IO/parser/unrecognized failures MUST be inconclusive.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:2:0: error: (deterministic) timeout at 'simp', maximum number of heartbeats (200000) has been reached"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:0: error: unknown module prefix 'Bogus'"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "<stdin>:2:0: error: no such file or directory (error code: 2)"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:4: error: unexpected token"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:0: error: some unrecognized failure"),
            None
        )
        .is_err());
        // expect_substring alone MUST NOT substitute for an affirmative proof rejection.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:0: error: custom domain rejection"),
            Some("custom domain rejection")
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:0: error: unknown identifier 'foo'"),
            None
        )
        .is_err());
        // Real Lean 4.36 mixed diagnostic: declaration failure MUST beat cascading tactic failure.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(
                false,
                1,
                false,
                false,
                false,
                "<stdin>:1:23: error(lean.unknownIdentifier): Unknown identifier `missingName`\n<stdin>:2:32: error: Tactic `rfl` failed: The left-hand side\n  1\nis not definitionally equal to the right-hand side\n  2\n"
            ),
            None
        )
        .is_err());
        // Specific runtime panic signature IS inconclusive, while identifier `noPanic` is a valid tactic rejection.
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "PANIC at Lean.Meta.whnf src/Lean/Meta/WHNF.lean:10:0"),
            None
        )
        .is_err());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(
                false,
                1,
                false,
                false,
                false,
                "Proof.lean:3:2: error: Tactic `rfl` failed: The left-hand side\n  noPanic\nis not definitionally equal to the right-hand side\n  0\n⊢ noPanic = 0\n"
            ),
            None
        )
        .unwrap()
        .is_some());
        assert!(classify_negative_lean_outcome(
            "m",
            "lean M",
            &mk(false, 1, false, false, false, "M.lean:1:0: error: Type mismatch\n  x\nhas type\n  Nat\nbut is expected to have type\n  String"),
            Some("custom domain rejection")
        )
        .unwrap()
        .is_some());
    }

    #[test]
    fn negative_control_rejects_generated_module_compile_failure() {
        let mk_err = || CmdOutcome {
            success: false,
            exit_code: 1,
            timed_out: false,
            killed_by_signal: false,
            stdout: "Kernels.lean:3:2: error: Type mismatch\n  Nat\nhas type\n  Nat\nbut is expected to have type\n  String".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            pipes_open: false,
        };
        let mut_gen_mods = vec!["Kernels".to_string()];
        let err = evaluate_negative_module_step(
            "mut_bad_gen",
            "Kernels",
            &mut_gen_mods,
            mk_err(),
            None,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, VerifyError::NegativeMismatch { .. }), "{err:?}");

        let ok = evaluate_negative_module_step(
            "mut_bad_gen",
            "DecideVerify",
            &mut_gen_mods,
            mk_err(),
            None,
            None,
        )
        .unwrap();
        assert!(ok.is_some());
    }

    #[test]
    fn classify_negative_json_uses_severity_boundaries() {
        // Review hardening (T2 turn 3): `lean --json` diagnostics classify
        // by severity, so program output can never join an error record in
        // either ordering. Verbatim Lean 4.36 `--json` bytes.
        let mk = |stdout: &str| CmdOutcome {
            success: false,
            exit_code: 1,
            timed_out: false,
            killed_by_signal: false,
            stdout: stdout.into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            pipes_open: false,
        };
        // Trailing information after a parser-only failure: inconclusive.
        let trailing = "{\"caption\":\"\",\"data\":\"unexpected character\",\"endPos\":null,\"fileName\":\"j7.lean\",\"isSilent\":false,\"keepFullRange\":true,\"kind\":\"[anonymous]\",\"pos\":{\"column\":11,\"line\":3},\"severity\":\"error\"}\n{\"caption\":\"\",\"data\":\"\\\"Function expected\\\"\",\"endPos\":{\"column\":5,\"line\":4},\"fileName\":\"j7.lean\",\"isSilent\":false,\"keepFullRange\":false,\"kind\":\"[anonymous]\",\"pos\":{\"column\":0,\"line\":4},\"severity\":\"information\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(trailing), &[]).is_err());
        // Leading information before a parser-only failure: inconclusive.
        let leading = "{\"kind\":\"[anonymous]\",\"severity\":\"information\",\"data\":\"\\\"Function expected\\\"\"}\n{\"kind\":\"[anonymous]\",\"severity\":\"error\",\"data\":\"unexpected character\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(leading), &[]).is_err());
        // Genuine decide refutation: credit.
        let decide = "{\"caption\":\"\",\"data\":\"Tactic `decide` proved that the proposition\\n  0 = 1\\nis false\",\"endPos\":{\"column\":30,\"line\":1},\"fileName\":\"j1.lean\",\"isSilent\":false,\"keepFullRange\":false,\"kind\":\"[anonymous]\",\"pos\":{\"column\":24,\"line\":1},\"severity\":\"error\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(decide), &[])
            .unwrap()
            .is_some());
        // Multiple recognized proof errors: credit.
        let multi = format!(
            "{}\n{}\n",
            serde_json::json!({"severity": "error", "kind": "Tactic.unsolvedGoals", "data": "unsolved goals\ncase left\n\u{22a2} True"}),
            serde_json::json!({"severity": "error", "kind": "[anonymous]", "data": "Type mismatch\n \"s\"\nhas type\n String\nbut is expected to have type\n Nat"}),
        );
        assert!(classify_negative_lean_json("m", "lean M", &mk(&multi), &[])
            .unwrap()
            .is_some());
        // Sorry-as-error renders with backticks in `--json`: credit.
        let sorry = "{\"kind\":\"hasSorry\",\"severity\":\"error\",\"data\":\"declaration uses `sorry`\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(sorry), &[])
            .unwrap()
            .is_some());
        // Unparseable diagnostics: inconclusive, never credit.
        assert!(classify_negative_lean_json("m", "lean M", &mk("not json\n"), &[]).is_err());
        // Unstructured stderr alongside diagnostics: inconclusive.
        let mut noisy = mk(&multi);
        noisy.stderr = "elan: toolchain error\n".into();
        assert!(classify_negative_lean_json("m", "lean M", &noisy, &[]).is_err());
        // Exit 1 with no error diagnostic: inconclusive.
        let no_errors = "{\"kind\":\"[anonymous]\",\"severity\":\"information\",\"data\":\"42\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(no_errors), &[]).is_err());
        // Verbatim `IO.userError "Function expected"` exception (review
        // turn 4): severity error, but the bare phrase without the
        // application shape is not a proof rejection.
        let userex = "{\"caption\":\"\",\"data\":\"Function expected\",\"endPos\":{\"column\":5,\"line\":3},\"fileName\":\"/tmp/j8.lean\",\"isSilent\":false,\"keepFullRange\":false,\"kind\":\"[anonymous]\",\"pos\":{\"column\":0,\"line\":3},\"severity\":\"error\"}\n";
        assert!(classify_negative_lean_json("m", "lean M", &mk(userex), &[]).is_err());
        // Credit returns decoded messages as separate records for
        // expectation matching.
        let (search, raw) = classify_negative_lean_json("m", "lean M", &mk(&multi), &[])
            .unwrap()
            .unwrap();
        assert_eq!(
            search,
            vec![
                "unsolved goals\ncase left\n⊢ True".to_string(),
                "Type mismatch\n \"s\"\nhas type\n String\nbut is expected to have type\n Nat"
                    .to_string(),
            ]
        );
        assert!(raw.contains("\"severity\":\"error\""));
    }

    #[test]
    fn negative_expectation_matches_decoded_diagnostics_only() {
        // Review turn 4: `expect_substring` matches decoded error text —
        // quoted content survives (JSON escaping would hide it), while
        // information records and serialization metadata can never match.
        let rec = |s: &str| vec![s.to_string()];
        assert!(check_negative_expectation(
            &rec("Tactic `decide` proved that the proposition\n  \"dog\" = \"cat\"\nis false"),
            "{\"severity\":\"error\",\"data\":\"Tactic `decide` proved that the proposition\\n  \\\"dog\\\" = \\\"cat\\\"\\nis false\"}",
            "\"dog\" = \"cat\"",
            "m",
        )
        .is_ok());
        let err = check_negative_expectation(
            &rec("unexpected character"),
            "{\"severity\":\"error\",\"data\":\"unexpected character\",\"endPos\":null}\n{\"severity\":\"information\",\"data\":\"Type mismatch\"}",
            "Type mismatch",
            "m",
        )
        .unwrap_err();
        assert!(matches!(err, VerifyError::NegativeMismatch { .. }));
        let err = check_negative_expectation(
            &rec("unexpected character"),
            "{\"severity\":\"error\",\"data\":\"unexpected character\",\"endPos\":null}",
            "endPos",
            "m",
        )
        .unwrap_err();
        assert!(err.to_string().contains("no single rejection diagnostic"), "{err}");
        // Full-review M2: the complete expectation must occur within ONE
        // record — a spanning expectation across two genuine decide errors
        // manufactured by joining must miss, while a genuine multiline
        // single diagnostic still matches.
        let two = vec![
            "Tactic `decide` proved that the proposition\n  1 = 2\nis false".to_string(),
            "Tactic `decide` proved that the proposition\n  2 = 3\nis false".to_string(),
        ];
        assert!(check_negative_expectation(
            &two,
            "raw",
            "is false\nTactic `decide` proved that the proposition",
            "m",
        )
        .is_err());
        assert!(check_negative_expectation(&two, "raw", "1 = 2\nis false", "m").is_ok());
    }

    #[test]
    fn affirmative_rejection_requires_full_shapes_and_path_markers() {
        // Full-review H1: every multi-part diagnostic is a conjunction and
        // engine markers apply on the audit path only. Bare exceptions —
        // including the reviewer's verbatim "type mismatch" and
        // "obligation failed" cases — are inconclusive everywhere.
        for bare in [
            "type mismatch",
            "Type mismatch",
            "application type mismatch",
            "Application type mismatch",
            "failed to synthesize",
            "unsolved goals",
            "omega could not prove",
            "simp made no progress",
            "no goals to be solved",
            "invalid alternative",
            "scalar_tac failed to prove the goal below.",
            "is not definitionally equal",
            "'change' tactic failed, pattern",
            "(kernel)",
        ] {
            assert!(
                !is_affirmative_proof_rejection(bare, false),
                "handwritten credited {bare:?}"
            );
            assert!(
                !is_affirmative_proof_rejection(bare, true),
                "audit credited {bare:?}"
            );
        }
        // The reviewer's "obligation failed" exception: inconclusive on the
        // handwritten path (engine markers never apply there). The audit
        // step runs only after every module step exited 0, so its
        // diagnostics come from the driver and olean-backed imports — a
        // re-elaborated non-olean module could only newly fail there via a
        // nondeterministic `#eval`, which is operator-visible flakiness,
        // not silent credit.
        assert!(!is_affirmative_proof_rejection("obligation failed", false));
        assert!(is_affirmative_proof_rejection("obligation failed", true));
        // Full shapes credit on both paths.
        for full in [
            "Type mismatch\n  \"s\"\nhas type\n  String\nbut is expected to have type\n  Nat",
            "Application type mismatch: The argument\n  \"s\"\nhas type\n  String\nbut is expected to have type\n  Nat\nin the application\n  g \"s\"",
            "failed to synthesize instance of type class\n  ToString (Nat → Nat)",
            "unsolved goals\ncase left\n⊢ True",
            "omega could not prove the goal:\nNo usable constraints found",
            "scalar_tac failed to prove the goal below.\n\nNote that scalar_tac is almost equivalent to:\n  scalar_tac_preprocess; omega\n\nGoal: \n⊢ False",
            "Invalid alternative name `bogus`: Expected `zero` or `succ`",
            "Not a definitional equality: the left-hand side\n  1\nis not definitionally equal to the right-hand side\n  2",
            "'change' tactic failed, pattern\n  ↑remTpm < ↑reqTokens\nis not definitionally equal to target\n  reqTokens ≥ remTpm",
        ] {
            assert!(
                is_affirmative_proof_rejection(full, false),
                "handwritten missed {full:?}"
            );
            assert!(
                is_affirmative_proof_rejection(full, true),
                "audit missed {full:?}"
            );
        }
        // Atomic single-line diagnostics credit on both paths.
        for atomic in [
            "declaration uses 'sorry'",
            "declaration uses `sorry`",
            "`simp` made no progress",
            "No goals to be solved",
            "(kernel) declaration has free variables",
        ] {
            assert!(is_affirmative_proof_rejection(atomic, false));
            assert!(is_affirmative_proof_rejection(atomic, true));
        }
        // Engine markers: audit path only, never handwritten.
        for engine in [
            "obligation 0_t: submitted_theorem t not found",
            "unapproved axiom Classical.choice in t",
            "expected a theorem, got t",
        ] {
            assert!(!is_affirmative_proof_rejection(engine, false));
            assert!(is_affirmative_proof_rejection(engine, true));
        }
    }

    // The kernel renderings are those of `Lean.Kernel.Exception.toMessageData`
    // in the pinned toolchain's `Lean/Message.lean`.
    fn failed_step(stdout: String) -> CmdOutcome {
        CmdOutcome {
            success: false,
            exit_code: 1,
            timed_out: false,
            killed_by_signal: false,
            stdout,
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            pipes_open: false,
        }
    }

    fn json_error(data: &str) -> String {
        serde_json::json!({"severity": "error", "kind": "[anonymous]", "data": data}).to_string()
    }

    #[test]
    fn kernel_resource_failures_are_not_rejections() {
        let genuine = json_error(
            "Type mismatch\n  x\nhas type\n  Nat\nbut is expected to have type\n  String",
        );
        for resource in [
            "(kernel) deterministic timeout",
            "(kernel) excessive memory consumption detected",
            "(kernel) deep recursion detected, use `set_option maxRecDepth <num>` to increase the limit",
            "(kernel) interrupted",
        ] {
            let alone = failed_step(json_error(resource));
            let err = classify_negative_lean_json("m", "lean M", &alone, &[]);
            assert!(
                matches!(err, Err(VerifyError::NegativeMismatch { .. })),
                "handwritten credited {resource:?}: {err:?}"
            );
            // A genuine rejection beside it does not make the run conclusive.
            let mixed = failed_step(format!("{genuine}\n{}", json_error(resource)));
            assert!(
                classify_negative_lean_json("m", "lean M", &mixed, &[]).is_err(),
                "handwritten credited a run containing {resource:?}"
            );
            let audit = failed_step(format!("M.lean:1:0: error: {resource}\n"));
            assert!(
                classify_negative_lean_outcome("m", "lean M", &audit, None).is_err(),
                "audit credited {resource:?}"
            );
        }
    }

    #[test]
    fn only_listed_kernel_type_errors_are_rejections() {
        for rejection in [
            "(kernel) declaration type mismatch, 't' has type\n  Nat\nbut it is expected to have type\n  String",
            "(kernel) declaration type mismatch",
            "(kernel) declaration has metavariables 't'",
            "(kernel) declaration has free variables 't', expression: \n  x",
            "(kernel) function expected\n  f a",
            "(kernel) type expected\n  a",
            "(kernel) let-declaration type mismatch 'x'",
            "(kernel) type mismatch at\n  a",
            "(kernel) application type mismatch\n  f a\nargument has type\n  Nat\nbut function has type\n  String → Nat",
            "(kernel) invalid projection\n  a",
            "(kernel) type of theorem 't' is not a proposition\n  Nat",
        ] {
            let out = failed_step(json_error(rejection));
            let credited = classify_negative_lean_json("m", "lean M", &out, &[]);
            assert!(matches!(credited, Ok(Some(_))), "{rejection:?}: {credited:?}");
        }
        // Name collisions and free-form kernel exceptions refute no proof.
        for other in [
            "(kernel) constant has already been declared 't'",
            "(kernel) compiler failed to check the declaration",
        ] {
            let out = failed_step(json_error(other));
            assert!(
                classify_negative_lean_json("m", "lean M", &out, &[]).is_err(),
                "credited {other:?}"
            );
        }
    }

    #[test]
    fn index_differences_name_only_what_changed() {
        let claim = |theorem: &str, statement: &str, axioms: &[&str], deps: &[&str]| {
            serde_json::json!({
                "theorem": theorem, "statement": statement, "axioms": axioms,
                "directSelectedDependencies": deps
            })
        };
        let index = |claims: Vec<Value>| -> RawProofIndex {
            serde_json::from_value(serde_json::json!({"lean": "4.36.0", "claims": claims})).unwrap()
        };
        let expected = index(vec![
            claim("kept", "kept_prop", &["Quot.sound"], &["kept_dep"]),
            claim("edited", "p", &["propext", "Quot.sound"], &["kept"]),
            claim("gone", "q", &[], &[]),
        ]);
        let actual = index(vec![
            claim("kept", "kept_prop", &["Quot.sound"], &["kept_dep"]),
            claim("edited", "r", &["propext", "Classical.choice"], &["kept"]),
            claim("new", "s", &[], &[]),
        ]);
        assert_eq!(
            index_differences(&actual, &expected),
            [
                "theorem edited: statement changed\nfrom: p\nto: r",
                "theorem edited: axioms changed, added [Classical.choice], removed [Quot.sound]",
                "theorem gone: claim removed",
                "theorem new: claim added",
            ]
        );
    }

    #[test]
    fn evidence_refs_need_a_proved_verdict_and_every_control_passed() {
        let cite = |verdict: &str, declared: usize, checked: usize, passed: usize| {
            let receipt: VerificationReceipt = serde_json::from_value(serde_json::json!({
                "schema": PROOF_RECEIPT_SCHEMA,
                "manifest_path": "verify.toml",
                "manifest_sha256": "0",
                "source_shas": {},
                "toolchain": {
                    "pinned_toolchain_file": "lean-toolchain",
                    "lean_version": "4.36.0",
                    "aeneas_pin": DEFAULT_AENEAS_PIN
                },
                "obligation_digest": "0",
                "claims": [{
                    "theorem": "t", "statement": "p", "axioms": [],
                    "direct_selected_dependencies": []
                }],
                "axioms_union": [],
                "negatives_declared": declared,
                "negatives_checked": checked,
                "negatives_passed": passed,
                "verdict": verdict,
                "receipt_sha256": "0123456789abcdef"
            }))
            .unwrap();
            receipt_with_proof_evidence(&receipt, |path, theorem, sha| {
                Ok(format!("{path}#{theorem}@{sha}"))
            })
            .unwrap()
        };
        for complete in [cite("proved", 2, 2, 2), cite("proved", 0, 0, 0)] {
            assert_eq!(
                complete["proof_evidence_refs"],
                serde_json::json!(["verify.toml#t@0123456789ab"])
            );
            assert!(complete.get("proof_evidence_withheld").is_none());
        }
        for (withheld, reason) in [
            (cite("typechecked", 2, 2, 2), "not \"proved\""),
            (cite("proved", 2, 0, 0), "0 of 2 negative controls ran"),
            (cite("proved", 2, 1, 1), "1 of 2 negative controls ran"),
            (cite("proved", 2, 2, 1), "1 of 2 negative controls passed"),
        ] {
            assert_eq!(withheld["proof_evidence_refs"], serde_json::json!([]));
            let text = withheld["proof_evidence_withheld"].as_str().unwrap();
            assert!(text.contains(reason), "{text}");
        }
    }

    #[test]
    fn bounded_command_handles_max_timeout_and_setsid_pipe_holder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            run_bounded_command(u64::MAX, Path::new("true"), &[], dir.path(), &[], 128, "max-to"),
            Err(VerifyError::Toolchain(_))
        ));

        let t0 = Instant::now();
        let detached = run_bounded_command(
            1,
            Path::new("sh"),
            &[
                "-c".to_string(),
                "setsid sh -c 'sleep 10' &".to_string(),
            ],
            dir.path(),
            &[],
            1024,
            "setsid-pipe-holder",
        )
        .unwrap();
        assert!(detached.timed_out && detached.pipes_open);
        assert!(
            t0.elapsed() < Duration::from_secs(4),
            "setsid pipe holder blocked for {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn capture_snapshot_reads_each_unique_path_exactly_once() {
        let manifest_toml = br#"
schema = "brain-verify/manifest@2"
name = "single-read"
toolchain_file = "lean-toolchain"
copy_sources = ["lean-toolchain", "comp/lakefile.toml", "comp/lake-manifest.json", "comp/config.json"]
[comparator]
config = "comp/config.json"
"#;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let (_, snap) = capture_snapshot_with_reader(
            "verify.toml".into(),
            manifest_toml.to_vec(),
            |norm| {
                let n = counts.entry(norm.to_string()).or_insert(0);
                *n += 1;
                if *n > 1 {
                    return Ok(b"MUTATED_ON_SECOND_READ".to_vec());
                }
                Ok(match norm {
                    "lean-toolchain" => b"leanprover/lean4:v4.36.0\n".to_vec(),
                    "comp/lakefile.toml" => b"name = \"c\"\n".to_vec(),
                    "comp/lake-manifest.json" => br#"{"version":"1.1.0","packages":[]}"#.to_vec(),
                    "comp/config.json" => br#"{"challenge_module":"C","solution_module":"S","theorem_names":["t"],"permitted_axioms":["propext"]}"#.to_vec(),
                    other => panic!("unexpected path {other}"),
                })
            },
        )
        .unwrap();
        assert!(counts.values().all(|&c| c == 1), "read counts: {counts:?}");
        assert_eq!(snap.comparator_axioms, vec!["propext"]);
        assert_eq!(
            snap.source_shas["comp/config.json"],
            sha256_hex(&snap.files["comp/config.json"])
        );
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
            "schema = \"brain-verify/manifest@2\"\nname = \"snap\"\ncopy_sources = [\"k.rs\"]\n[rust_extract]\nentry = \"k.rs\"\n",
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
            Err(AuditError::SemanticMismatch { .. })
        ));
    }
}
