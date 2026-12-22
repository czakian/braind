//! Disposable Charon -> Aeneas -> Lean 4.36 replay engine, `ProofIndex` audit,
//! negative-control mutant runner, optional `lake comparator --paranoid`,
//! SHA-256 `VerificationReceipt`, and on-disk freshness check.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Result, VerifyError};
use crate::freshness_kernel::check_receipt_freshness;
use crate::manifest::{
    resolve_contained_file, resolve_contained_manifest, validate_rel_path, AuditSpec,
    RustExtractSpec, VerifyManifest, PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};

pub const DEFAULT_AENEAS_PIN: &str = "b89ab1e";
pub const PROOF_INDEX_LEAN: &str =
    include_str!("../../../clients/lean4/example/ProofIndex.lean");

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
    pub timeout_secs: u64,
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

fn resolve_tool_binary(data_dir: Option<&Path>, pinned_rel: &str, fallback_name: &str) -> PathBuf {
    if let Some(dir) = data_dir {
        let candidate = dir.join(DEFAULT_AENEAS_PIN).join(pinned_rel);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(fallback_name)
}

fn probe_tool(binary: &Path, args: &[&str]) -> ToolProbe {
    match Command::new(binary).args(args).output() {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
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
            error: Some(format!(
                "exited {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            )),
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
    let charon_bin = resolve_tool_binary(effective_dir, "charon", "charon");
    let aeneas_bin = resolve_tool_binary(effective_dir, "aeneas", "aeneas");
    let backend_exists = effective_dir
        .is_some_and(|d| d.join(DEFAULT_AENEAS_PIN).join("backends/lean").is_dir());

    ToolchainStatus {
        pin: DEFAULT_AENEAS_PIN.to_string(),
        data_dir: effective_dir.map(|d| d.display().to_string()),
        lean: probe_tool(Path::new("lean"), &["--version"]),
        lake: probe_tool(Path::new("lake"), &["--version"]),
        charon: probe_tool(&charon_bin, &["version"]),
        aeneas: probe_tool(&aeneas_bin, &["-version"]),
        aeneas_lean_backend: backend_exists,
    }
}

/// Validate Charon's `.llbc` JSON output before invoking Aeneas.
///
/// Charon can exit 0 after a short write; validating JSON integrity,
/// `has_errors == false`, and `translated.crate_name` prevents misleading
/// Aeneas failures.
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
    let out = Command::new("lake")
        .current_dir(&backend)
        .args(["env", "printenv", "LEAN_PATH"])
        .output()
        .map_err(|e| VerifyError::Toolchain(format!("running lake env printenv LEAN_PATH: {e}")))?;
    if !out.status.success() {
        return Err(VerifyError::Toolchain(format!(
            "cannot resolve Aeneas Lean imports ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let base = String::from_utf8(out.stdout)
        .map_err(|e| VerifyError::Toolchain(format!("non-UTF-8 LEAN_PATH: {e}")))?;
    Ok(format!("{}:{}", work_dir.display(), base.trim()))
}

struct CmdOutcome {
    success: bool,
    exit_code: i32,
    stdout: String,
    stderr: String,
}

fn run_with_timeout(
    timeout_secs: u64,
    program: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(&str, &str)],
    step: &str,
) -> Result<CmdOutcome> {
    let mut cmd = Command::new("timeout");
    cmd.arg(timeout_secs.to_string())
        .arg(program)
        .args(args)
        .current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| VerifyError::CommandFailed {
        step: step.to_string(),
        detail: format!("failed to spawn timeout {}: {e}", program.display()),
    })?;
    Ok(CmdOutcome {
        success: out.status.success(),
        exit_code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

fn require_success(outcome: CmdOutcome, step: &str) -> Result<CmdOutcome> {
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

fn run_rust_extract(
    extract: &RustExtractSpec,
    crate_name: &str,
    work_dir: &Path,
    data_dir: &Path,
    timeout_secs: u64,
) -> Result<Vec<String>> {
    let before = list_lean_files_in_dir(work_dir)?;
    let charon_bin = resolve_tool_binary(Some(data_dir), "charon", "charon");
    let aeneas_bin = resolve_tool_binary(Some(data_dir), "aeneas", "aeneas");
    let tmp_str = work_dir.display().to_string();

    let charon_args = vec![
        "rustc".to_string(),
        "--preset=aeneas".to_string(),
        "--sysroot".to_string(),
        "default".to_string(),
        "--".to_string(),
        "--crate-type=lib".to_string(),
        format!("--edition={}", extract.edition),
        extract.entry.display().to_string(),
    ];
    let charon_out = run_with_timeout(
        timeout_secs,
        &charon_bin,
        &charon_args,
        work_dir,
        &[("TMPDIR", &tmp_str)],
        "charon",
    )?;
    require_success(charon_out, "charon")?;

    let llbc_path = work_dir.join(format!("{crate_name}.llbc"));
    check_llbc(&llbc_path)?;

    let aeneas_args = vec![
        "-backend".to_string(),
        "lean".to_string(),
        format!("{crate_name}.llbc"),
    ];
    let aeneas_out = run_with_timeout(
        timeout_secs,
        &aeneas_bin,
        &aeneas_args,
        work_dir,
        &[("TMPDIR", &tmp_str)],
        "aeneas",
    )?;
    require_success(aeneas_out, "aeneas")?;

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
    run_with_timeout(
        timeout_secs,
        Path::new("lean"),
        &args,
        work_dir,
        &[("TMPDIR", &tmp_str), ("LEAN_PATH", lean_path_val)],
        &format!("lean {module_name}"),
    )
}

struct AuditResult {
    lean_version: String,
    claims: Vec<ClaimRecord>,
    axioms_union: Vec<String>,
}

fn audit_claims_and_compare(
    audit_stdout: &str,
    audit_spec: &AuditSpec,
    expected_bytes: &[u8],
) -> Result<AuditResult> {
    let checked_val: Value = serde_json::from_str(audit_stdout).map_err(|e| {
        VerifyError::AuditFailed(format!(
            "audit module {:?} did not emit valid JSON: {e}\noutput:\n{audit_stdout}",
            audit_spec.module
        ))
    })?;
    let raw: RawProofIndex = serde_json::from_value(checked_val.clone()).map_err(|e| {
        VerifyError::AuditFailed(format!("audit JSON schema mismatch: {e}\n{checked_val:#}"))
    })?;

    let allowed: BTreeSet<&str> = audit_spec
        .allowed_axioms
        .iter()
        .map(String::as_str)
        .collect();
    let mut axioms_union = BTreeSet::new();
    let mut claims = Vec::with_capacity(raw.claims.len());

    for claim in raw.claims {
        for ax in &claim.axioms {
            if !STANDARD_AXIOMS.contains(&ax.as_str()) {
                return Err(VerifyError::AuditFailed(format!(
                    "theorem {:?} uses non-standard axiom {ax:?}",
                    claim.theorem
                )));
            }
            if !allowed.contains(ax.as_str()) {
                return Err(VerifyError::AuditFailed(format!(
                    "theorem {:?} uses disallowed axiom {ax:?} (allowed: {:?})",
                    claim.theorem, audit_spec.allowed_axioms
                )));
            }
            axioms_union.insert(ax.clone());
        }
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

    let expected_val: Value = serde_json::from_slice(expected_bytes).map_err(|e| {
        VerifyError::AuditFailed(format!("expected_index is not valid JSON: {e}"))
    })?;
    if checked_val != expected_val {
        return Err(VerifyError::AuditFailed(format!(
            "audit output differs from expected_index {:?}.\nactual:\n{checked_val:#}\nexpected:\n{expected_val:#}",
            audit_spec.expected_index.display()
        )));
    }

    Ok(AuditResult {
        lean_version: raw.lean,
        claims,
        axioms_union: axioms_union.into_iter().collect(),
    })
}

fn copy_declared_inputs(
    manifest: &VerifyManifest,
    repo_root: &Path,
    build_root: &Path,
    work_dir: &Path,
) -> Result<()> {
    for rel in &manifest.copy_sources {
        let (src, norm) = resolve_contained_file(repo_root, rel, "copy_sources")?;
        let dest = build_root.join(&norm);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dest)?;
    }
    // Always materialize the pinned toolchain file so elan resolves it inside
    // scratch even when copy_sources omits toolchain_file.
    let (tc_src, tc_norm) =
        resolve_contained_file(repo_root, &manifest.toolchain_file, "toolchain_file")?;
    let tc_dest = build_root.join(&tc_norm);
    if !tc_dest.exists() {
        if let Some(parent) = tc_dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&tc_src, &tc_dest)?;
    }
    fs::create_dir_all(work_dir)?;
    if manifest.proof_index_helper == Some(true) {
        fs::write(work_dir.join("ProofIndex.lean"), PROOF_INDEX_LEAN)?;
    }
    Ok(())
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
        let out = run_lean_module(
            "ProofIndex",
            true,
            work_dir,
            lean_path_val,
            opts.timeout_secs,
            opts.memory_mib,
        )?;
        require_success(out, "lean ProofIndex")?;
    }
    for module in &manifest.lean_modules {
        let out = run_lean_module(
            &module.name,
            module.emit_olean,
            work_dir,
            lean_path_val,
            opts.timeout_secs,
            opts.memory_mib,
        )?;
        require_success(out, &format!("lean {}", module.name))?;
    }
    if let Some(audit) = &manifest.audit {
        let out = run_lean_module(
            &audit.module,
            false,
            work_dir,
            lean_path_val,
            opts.timeout_secs,
            opts.memory_mib,
        )?;
        let out = require_success(out, &format!("lean {}", audit.module))?;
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
    claims: &[ClaimRecord],
    axioms_union: &[String],
    proof_index_helper_sha256: Option<&str>,
    expected_index_sha256: Option<&str>,
    comparator: Option<&ComparatorReport>,
) -> String {
    let payload = serde_json::json!({
        "manifest_sha256": manifest_sha256,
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

fn scratch_parent() -> PathBuf {
    env::var_os("TMPDIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/var/tmp"))
}

fn work_dir_for(build_root: &Path, manifest: &VerifyManifest) -> PathBuf {
    match &manifest.work_subdir {
        Some(sub) => build_root.join(sub),
        None => build_root.to_path_buf(),
    }
}

/// Replay a `verify.toml` manifest inside a fresh disposable scratch directory,
/// optionally running negative-control mutants and `lake comparator`.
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

    let (manifest, manifest_rel, manifest_bytes) = VerifyManifest::load(manifest_path, repo_root)?;
    let manifest_sha256 = sha256_hex(&manifest_bytes);
    let data_dir = resolve_data_dir(opts.data_dir.as_deref())?;

    // Hash every declared input, toolchain pin file, expected_index, and comparator config.
    let mut source_shas = BTreeMap::new();
    for rel in &manifest.copy_sources {
        let (abs, norm) = resolve_contained_file(repo_root, rel, "copy_sources")?;
        source_shas.insert(norm, sha256_hex(&fs::read(abs)?));
    }
    let (tc_abs, tc_norm) =
        resolve_contained_file(repo_root, &manifest.toolchain_file, "toolchain_file")?;
    let tc_bytes = fs::read(tc_abs)?;
    let pinned_toolchain_file = String::from_utf8_lossy(&tc_bytes).trim().to_string();
    source_shas.insert(tc_norm, sha256_hex(&tc_bytes));

    let (expected_index_bytes, expected_index_sha256) = if let Some(audit) = &manifest.audit {
        let (idx_abs, idx_norm) =
            resolve_contained_file(repo_root, &audit.expected_index, "audit.expected_index")?;
        let bytes = fs::read(idx_abs)?;
        let sha = sha256_hex(&bytes);
        source_shas.insert(idx_norm, sha.clone());
        (Some(bytes), Some(sha))
    } else {
        (None, None)
    };

    let comparator_abs_norm = if let Some(comp) = &manifest.comparator {
        let (cfg_abs, cfg_norm) =
            resolve_contained_file(repo_root, &comp.config, "comparator.config")?;
        source_shas.insert(cfg_norm.clone(), sha256_hex(&fs::read(&cfg_abs)?));
        Some((cfg_abs, cfg_norm, comp.paranoid))
    } else {
        None
    };

    let proof_index_helper_sha256 = if manifest.proof_index_helper == Some(true) {
        Some(sha256_hex(PROOF_INDEX_LEAN.as_bytes()))
    } else {
        None
    };

    let parent = scratch_parent();
    let build = tempfile::Builder::new()
        .prefix("brain-verify-")
        .tempdir_in(&parent)?;
    let work_dir = work_dir_for(build.path(), &manifest);
    copy_declared_inputs(&manifest, repo_root, build.path(), &work_dir)?;

    let lp = lean_path(&data_dir, &work_dir)?;
    let generated_lean_files = if let Some(extract) = &manifest.rust_extract {
        let crate_name = manifest
            .effective_crate_name()
            .ok_or_else(|| VerifyError::InvalidManifest("missing crate_name".into()))?;
        run_rust_extract(extract, &crate_name, &work_dir, &data_dir, opts.timeout_secs)?
    } else {
        Vec::new()
    };

    let audit_result = run_lean_and_audit(
        &manifest,
        &work_dir,
        &lp,
        opts,
        expected_index_bytes.as_deref(),
    )?;
    let (audit_lean_ver, claims, axioms_union) = match audit_result {
        Some(res) => (Some(res.lean_version), res.claims, res.axioms_union),
        None => (None, Vec::new(), Vec::new()),
    };

    let comparator_report = if let Some((cfg_abs, cfg_norm, paranoid)) = comparator_abs_norm {
        let mut args = vec!["comparator".to_string()];
        if paranoid {
            args.push("--paranoid".to_string());
        }
        args.push(format!("--config={}", cfg_abs.display()));
        let comp_cwd = if work_dir.join("lake-manifest.json").is_file() {
            work_dir.as_path()
        } else {
            repo_root
        };
        let out = run_with_timeout(
            opts.timeout_secs,
            Path::new("lake"),
            &args,
            comp_cwd,
            &[],
            "lake comparator",
        )?;
        if !out.success {
            return Err(VerifyError::ComparatorFailed(format!(
                "exit {}\nstdout:\n{}\nstderr:\n{}",
                out.exit_code, out.stdout, out.stderr
            )));
        }
        Some(ComparatorReport {
            config: cfg_norm,
            paranoid,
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
            copy_declared_inputs(&manifest, repo_root, mut_build.path(), &mut_work)?;

            let target = mut_build.path().join(&neg.file);
            let content = fs::read_to_string(&target).map_err(|e| VerifyError::NegativeMismatch {
                name: neg.name.clone(),
                detail: format!("cannot read {:?}: {e}", neg.file),
            })?;
            let count = content.matches(&neg.find).count();
            if count != 1 {
                return Err(VerifyError::NegativeMismatch {
                    name: neg.name.clone(),
                    detail: format!(
                        "expected pattern {:?} to match exactly once in {:?}, found {count}",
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
                if let Err(err) =
                    run_rust_extract(extract, &crate_name, &mut_work, &data_dir, opts.timeout_secs)
                {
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

            if should_auto_compile_proof_index(&manifest) {
                let out = run_lean_module(
                    "ProofIndex",
                    true,
                    &mut_work,
                    &mut_lp,
                    opts.timeout_secs,
                    opts.memory_mib,
                )?;
                if !out.success {
                    caught_output = Some(format!("{}\n{}", out.stdout, out.stderr));
                }
            }

            if caught_output.is_none() {
                for module in &manifest.lean_modules {
                    let out = run_lean_module(
                        &module.name,
                        module.emit_olean,
                        &mut_work,
                        &mut_lp,
                        opts.timeout_secs,
                        opts.memory_mib,
                    )?;
                    if !out.success {
                        caught_output = Some(format!("{}\n{}", out.stdout, out.stderr));
                        break;
                    }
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
                    if !out.success {
                        caught_output = Some(format!("{}\n{}", out.stdout, out.stderr));
                    } else if let Some(expected) = expected_index_bytes.as_deref() {
                        if let Err(err) = audit_claims_and_compare(&out.stdout, audit, expected) {
                            caught_output = Some(format!("{}\n{}\n{err}", out.stdout, out.stderr));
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

    let status = toolchain_status(Some(&data_dir));
    let lean_version = audit_lean_ver
        .or(status.lean.version)
        .unwrap_or_else(|| "unknown".to_string());

    let obligation_digest = compute_obligation_digest(
        &manifest_sha256,
        &claims,
        &axioms_union,
        proof_index_helper_sha256.as_deref(),
        expected_index_sha256.as_deref(),
        comparator_report.as_ref(),
    );

    let mut receipt = VerificationReceipt {
        schema: PROOF_RECEIPT_SCHEMA.to_string(),
        manifest_path: manifest_rel,
        manifest_sha256,
        source_shas,
        toolchain: ToolchainReceipt {
            pinned_toolchain_file,
            lean_version,
            charon_version: if manifest.rust_extract.is_some() {
                status.charon.version
            } else {
                None
            },
            aeneas_version: if manifest.rust_extract.is_some() {
                status.aeneas.version
            } else {
                None
            },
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
        verdict: "proved".to_string(),
        receipt_sha256: String::new(),
    };
    receipt.receipt_sha256 = compute_receipt_sha256(&receipt);
    Ok(receipt)
}

/// Verify a [`VerificationReceipt`] against the live files under `repo_root`,
/// delegating the final boolean decision to [`check_receipt_freshness`].
pub fn check_receipt_freshness_on_disk(
    receipt: &VerificationReceipt,
    repo_root: &Path,
) -> Result<FreshnessReport> {
    let mut drifted_files = Vec::new();
    let mut missing_files = Vec::new();

    let _ = validate_rel_path(Path::new(&receipt.manifest_path), "receipt.manifest_path")?;
    let mut disk_manifest: Option<VerifyManifest> = None;
    let manifest_matches =
        match resolve_contained_manifest(Path::new(&receipt.manifest_path), repo_root) {
            Ok((abs, _)) => match fs::read(abs) {
                Ok(bytes) => {
                    if sha256_hex(&bytes) == receipt.manifest_sha256 {
                        if let Ok(text) = std::str::from_utf8(&bytes) {
                            disk_manifest = VerifyManifest::parse_and_validate(text, repo_root).ok();
                        }
                        true
                    } else {
                        drifted_files.push(receipt.manifest_path.clone());
                        false
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    missing_files.push(receipt.manifest_path.clone());
                    false
                }
                Err(e) => return Err(VerifyError::Io(e)),
            },
            Err(VerifyError::Io(e)) if e.kind() == ErrorKind::NotFound => {
                missing_files.push(receipt.manifest_path.clone());
                false
            }
            Err(e) => return Err(e),
        };

    for (rel_path, expected_sha) in &receipt.source_shas {
        match resolve_contained_file(repo_root, Path::new(rel_path), "receipt.source_shas") {
            Ok((abs, _)) => match fs::read(abs) {
                Ok(bytes) => {
                    if sha256_hex(&bytes) != *expected_sha {
                        drifted_files.push(rel_path.clone());
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    missing_files.push(rel_path.clone());
                }
                Err(e) => return Err(VerifyError::Io(e)),
            },
            Err(VerifyError::Io(e)) if e.kind() == ErrorKind::NotFound => {
                missing_files.push(rel_path.clone());
            }
            Err(e) => return Err(e),
        }
    }

    let expected_obligation = compute_obligation_digest(
        &receipt.manifest_sha256,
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
        && receipt.obligation_digest == expected_obligation
        && receipt.receipt_sha256 == expected_receipt_sha;

    let verdict_proved = receipt.verdict == "proved";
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
    let all_inputs_match = manifest_matches && drifted_files.is_empty() && missing_files.is_empty();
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
