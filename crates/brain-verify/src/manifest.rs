//! Generalized `verify.toml` manifest schema and strict path validation.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Result, VerifyError};

pub const MANIFEST_SCHEMA: &str = "brain-verify/manifest@1";
pub const PROOF_RECEIPT_SCHEMA: &str = "brain-verify/proof-receipt@1";
pub const STANDARD_AXIOMS: [&str; 3] = ["propext", "Classical.choice", "Quot.sound"];

fn default_toolchain_file() -> PathBuf {
    PathBuf::from("lean-toolchain")
}

fn default_edition() -> String {
    "2021".to_string()
}

fn default_true() -> bool {
    true
}

fn default_allowed_axioms() -> Vec<String> {
    STANDARD_AXIOMS.iter().map(|s| (*s).to_string()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifyManifest {
    pub schema: String,
    pub name: String,
    #[serde(default = "default_toolchain_file")]
    pub toolchain_file: PathBuf,
    #[serde(default)]
    pub work_subdir: Option<PathBuf>,
    pub copy_sources: Vec<PathBuf>,
    #[serde(default)]
    pub proof_index_helper: Option<bool>,
    #[serde(default)]
    pub rust_extract: Option<RustExtractSpec>,
    #[serde(default)]
    pub lean_modules: Vec<LeanModuleSpec>,
    #[serde(default)]
    pub audit: Option<AuditSpec>,
    #[serde(default)]
    pub negatives: Vec<NegativeMutationSpec>,
    #[serde(default)]
    pub comparator: Option<ComparatorSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RustExtractSpec {
    /// Entry `.rs` file relative to the effective working directory (`work_subdir` or repo root).
    pub entry: PathBuf,
    #[serde(default = "default_edition")]
    pub edition: String,
    #[serde(default)]
    pub crate_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeanModuleSpec {
    pub name: String,
    #[serde(default = "default_true")]
    pub emit_olean: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditSpec {
    pub module: String,
    pub expected_index: PathBuf,
    #[serde(default = "default_allowed_axioms")]
    pub allowed_axioms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NegativeMutationSpec {
    pub name: String,
    pub file: PathBuf,
    pub find: String,
    pub replace: String,
    #[serde(default)]
    pub expect_substring: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComparatorSpec {
    pub config: PathBuf,
    #[serde(default = "default_true")]
    pub paranoid: bool,
}

/// Validate a repo-relative path string and reject absolute paths, `..`, `.`,
/// control characters, `.llbc`, and `.olean` artifacts.
pub fn validate_rel_path(path: &Path, label: &str) -> Result<String> {
    if path.as_os_str().is_empty() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path must not be empty"
        )));
    }
    if path.is_absolute() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: absolute path not allowed: {}",
            path.display()
        )));
    }

    let mut segments = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    VerifyError::PathViolation(format!(
                        "{label}: path must be valid UTF-8: {}",
                        path.display()
                    ))
                })?;
                if s.is_empty() || s.chars().any(char::is_control) {
                    return Err(VerifyError::PathViolation(format!(
                        "{label}: invalid path segment in {}",
                        path.display()
                    )));
                }
                segments.push(s);
            }
            Component::ParentDir => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: parent traversal '..' not allowed: {}",
                    path.display()
                )));
            }
            Component::CurDir => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: redundant '.' segment not allowed: {}",
                    path.display()
                )));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: non-relative path not allowed: {}",
                    path.display()
                )));
            }
        }
    }

    if segments.is_empty() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path must not be empty"
        )));
    }

    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if lower == "llbc" || lower == "olean" {
            return Err(VerifyError::PathViolation(format!(
                "{label}: generated artifact '.{lower}' is forbidden as an input: {}",
                path.display()
            )));
        }
    }

    Ok(segments.join("/"))
}

/// Resolve a repo-relative file path and ensure its canonical target exists as
/// a regular file strictly inside `canonical_root` (blocking symlink escapes).
pub fn resolve_contained_file(
    repo_root: &Path,
    rel: &Path,
    label: &str,
) -> Result<(PathBuf, String)> {
    let norm = validate_rel_path(rel, label)?;
    let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
        VerifyError::PathViolation(format!(
            "{label}: cannot canonicalize repo_root {}: {e}",
            repo_root.display()
        ))
    })?;
    let candidate = canonical_root.join(&norm);
    let canonical_candidate = fs::canonicalize(&candidate).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VerifyError::Io(e)
        } else {
            VerifyError::PathViolation(format!(
                "{label}: cannot canonicalize {}: {e}",
                candidate.display()
            ))
        }
    })?;
    if !canonical_candidate.starts_with(&canonical_root) || canonical_candidate == canonical_root {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} resolves outside repo_root {}",
            canonical_root.display()
        )));
    }
    if !canonical_candidate.is_file() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} is not a regular file"
        )));
    }
    Ok((canonical_candidate, norm))
}

/// Ensure an arbitrary manifest path stays strictly under `repo_root` and
/// return its canonical path plus normalized repo-relative string.
pub fn resolve_contained_manifest(manifest_path: &Path, repo_root: &Path) -> Result<(PathBuf, String)> {
    let canonical_root = fs::canonicalize(repo_root).map_err(|e| {
        VerifyError::PathViolation(format!(
            "manifest: cannot canonicalize repo_root {}: {e}",
            repo_root.display()
        ))
    })?;
    let joined = if manifest_path.is_absolute() {
        manifest_path.to_path_buf()
    } else {
        let _ = validate_rel_path(manifest_path, "manifest_path")?;
        repo_root.join(manifest_path)
    };
    let canonical_manifest = fs::canonicalize(&joined).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            VerifyError::Io(e)
        } else {
            VerifyError::PathViolation(format!(
                "manifest: cannot canonicalize {}: {e}",
                joined.display()
            ))
        }
    })?;
    if !canonical_manifest.starts_with(&canonical_root) || canonical_manifest == canonical_root {
        return Err(VerifyError::PathViolation(format!(
            "manifest: path {} resolves outside repo_root {}",
            manifest_path.display(),
            canonical_root.display()
        )));
    }
    if !canonical_manifest.is_file() {
        return Err(VerifyError::PathViolation(format!(
            "manifest: {} is not a regular file",
            manifest_path.display()
        )));
    }
    let rel = canonical_manifest
        .strip_prefix(&canonical_root)
        .map_err(|_| VerifyError::PathViolation("manifest escaped repo_root".into()))?;
    let norm = validate_rel_path(rel, "manifest_path")?;
    Ok((canonical_manifest, norm))
}

fn validate_module_name(name: &str, label: &str) -> Result<()> {
    if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
        return Err(VerifyError::InvalidManifest(format!(
            "{label}: invalid module name {name:?}"
        )));
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(VerifyError::InvalidManifest(format!(
            "{label}: module name {name:?} must not contain path separators or '..'"
        )));
    }
    if name.ends_with(".lean") || name.ends_with(".olean") {
        return Err(VerifyError::InvalidManifest(format!(
            "{label}: module name {name:?} must omit file extension"
        )));
    }
    for seg in name.split('.') {
        if seg.is_empty()
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(VerifyError::InvalidManifest(format!(
                "{label}: invalid module segment {seg:?} in {name:?}"
            )));
        }
    }
    Ok(())
}

impl VerifyManifest {
    /// Parse and strictly validate a `verify.toml` manifest against `repo_root`.
    pub fn load(manifest_path: &Path, repo_root: &Path) -> Result<(Self, String, Vec<u8>)> {
        let (canonical_manifest, norm_manifest_rel) =
            resolve_contained_manifest(manifest_path, repo_root)?;
        let bytes = fs::read(&canonical_manifest)?;
        let text = std::str::from_utf8(&bytes).map_err(|e| {
            VerifyError::InvalidManifest(format!("manifest is not valid UTF-8: {e}"))
        })?;
        let manifest: VerifyManifest = toml::from_str(text)?;
        manifest.validate(repo_root)?;
        Ok((manifest, norm_manifest_rel, bytes))
    }

    /// Parse and validate from TOML text against `repo_root`.
    pub fn parse_and_validate(text: &str, repo_root: &Path) -> Result<Self> {
        let manifest: VerifyManifest = toml::from_str(text)?;
        manifest.validate(repo_root)?;
        Ok(manifest)
    }

    pub fn validate(&self, repo_root: &Path) -> Result<()> {
        if self.schema != MANIFEST_SCHEMA {
            return Err(VerifyError::InvalidManifest(format!(
                "unsupported schema {:?}, expected {MANIFEST_SCHEMA:?}",
                self.schema
            )));
        }
        if self.name.trim().is_empty() {
            return Err(VerifyError::InvalidManifest(
                "name must not be empty".into(),
            ));
        }

        let work_subdir_norm = match &self.work_subdir {
            Some(sub) => Some(validate_rel_path(sub, "work_subdir")?),
            None => None,
        };

        let _ = resolve_contained_file(repo_root, &self.toolchain_file, "toolchain_file")?;

        if self.copy_sources.is_empty() {
            return Err(VerifyError::InvalidManifest(
                "copy_sources must contain at least one source file".into(),
            ));
        }

        let mut seen_sources = BTreeSet::new();
        for (idx, src) in self.copy_sources.iter().enumerate() {
            let label = format!("copy_sources[{idx}]");
            let (_, norm) = resolve_contained_file(repo_root, src, &label)?;
            if !seen_sources.insert(norm.clone()) {
                return Err(VerifyError::InvalidManifest(format!(
                    "duplicate entry {norm:?} in copy_sources"
                )));
            }
        }

        if self.proof_index_helper == Some(true) {
            let dest_rel = match &work_subdir_norm {
                Some(sub) => format!("{sub}/ProofIndex.lean"),
                None => "ProofIndex.lean".to_string(),
            };
            if seen_sources.contains(&dest_rel) {
                return Err(VerifyError::InvalidManifest(format!(
                    "proof_index_helper=true collides with copy_sources entry {dest_rel:?}"
                )));
            }
        }

        if let Some(extract) = &self.rust_extract {
            let entry_norm = validate_rel_path(&extract.entry, "rust_extract.entry")?;
            if extract.entry.extension().and_then(|e| e.to_str()) != Some("rs") {
                return Err(VerifyError::InvalidManifest(format!(
                    "rust_extract.entry must end in '.rs', got {entry_norm:?}"
                )));
            }
            if !matches!(extract.edition.as_str(), "2015" | "2018" | "2021" | "2024") {
                return Err(VerifyError::InvalidManifest(format!(
                    "unsupported rust_extract.edition {:?}",
                    extract.edition
                )));
            }
            let full_entry = match &work_subdir_norm {
                Some(sub) => format!("{sub}/{entry_norm}"),
                None => entry_norm.clone(),
            };
            if !seen_sources.contains(&full_entry) {
                return Err(VerifyError::InvalidManifest(format!(
                    "rust_extract.entry {entry_norm:?} (resolved as {full_entry:?}) must be listed in copy_sources"
                )));
            }
            if let Some(crate_name) = &extract.crate_name {
                if crate_name.is_empty()
                    || !crate_name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return Err(VerifyError::InvalidManifest(format!(
                        "invalid rust_extract.crate_name {crate_name:?}"
                    )));
                }
            } else if extract.entry.file_stem().and_then(|s| s.to_str()).is_none() {
                return Err(VerifyError::InvalidManifest(
                    "rust_extract.entry must have a UTF-8 file stem".into(),
                ));
            }
        }

        let mut seen_modules = BTreeSet::new();
        for (idx, module) in self.lean_modules.iter().enumerate() {
            let label = format!("lean_modules[{idx}]");
            validate_module_name(&module.name, &label)?;
            if !seen_modules.insert(module.name.clone()) {
                return Err(VerifyError::InvalidManifest(format!(
                    "duplicate module {:?} in lean_modules",
                    module.name
                )));
            }
        }

        if let Some(audit) = &self.audit {
            validate_module_name(&audit.module, "audit.module")?;
            if seen_modules.contains(&audit.module) {
                return Err(VerifyError::InvalidManifest(format!(
                    "audit.module {:?} must not duplicate an entry in lean_modules",
                    audit.module
                )));
            }
            let _ =
                resolve_contained_file(repo_root, &audit.expected_index, "audit.expected_index")?;
            for ax in &audit.allowed_axioms {
                if !STANDARD_AXIOMS.contains(&ax.as_str()) {
                    return Err(VerifyError::InvalidManifest(format!(
                        "audit.allowed_axioms contains non-standard axiom {ax:?}"
                    )));
                }
            }
        }

        let mut seen_negatives = BTreeSet::new();
        for (idx, neg) in self.negatives.iter().enumerate() {
            let label = format!("negatives[{idx}]");
            if neg.name.trim().is_empty() {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}.name must not be empty"
                )));
            }
            if !seen_negatives.insert(neg.name.clone()) {
                return Err(VerifyError::InvalidManifest(format!(
                    "duplicate negative-control name {:?}",
                    neg.name
                )));
            }
            let file_norm = validate_rel_path(&neg.file, &format!("{label}.file"))?;
            if !seen_sources.contains(&file_norm) {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}.file {file_norm:?} must be listed in copy_sources"
                )));
            }
            if neg.find.is_empty() {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}.find must not be empty"
                )));
            }
            if let Some(sub) = &neg.expect_substring {
                if sub.is_empty() {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}.expect_substring must not be empty when provided"
                    )));
                }
            }
            let is_rs = neg
                .file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"));
            if is_rs && self.rust_extract.is_none() {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}: Rust negative mutant {file_norm:?} requires rust_extract to be configured"
                )));
            }
        }

        if let Some(comp) = &self.comparator {
            let _ = resolve_contained_file(repo_root, &comp.config, "comparator.config")?;
        }

        Ok(())
    }

    pub fn effective_crate_name(&self) -> Option<String> {
        self.rust_extract.as_ref().map(|ex| {
            ex.crate_name
                .clone()
                .unwrap_or_else(|| ex.entry.file_stem().unwrap().to_string_lossy().into_owned())
        })
    }
}
