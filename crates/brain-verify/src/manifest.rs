//! Generalized `verify.toml` manifest schema and strict path validation.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Result, VerifyError};

pub const MANIFEST_SCHEMA: &str = "brain-verify/manifest@2";
pub const PROOF_RECEIPT_SCHEMA: &str = "brain-verify/proof-receipt@2";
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
    pub obligations: Vec<ObligationSpec>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// Stable generated imports for proofs with a narrow dependency graph.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lean_partitions: Vec<LeanPartition>,
    /// Imports for the final generated range. Omit to re-export every
    /// group. An explicit list adds to the implicit shared prelude.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean_root_imports: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeanPartition {
    pub module: String,
    /// Last emitted function in this group, relative to the crate namespace.
    /// The first group is the shared prelude and omits this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// Extra generated modules to import, in addition to the shared prelude.
    /// Each must have been declared earlier in this extraction.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
}

fn validate_partition_imports(
    name: &str,
    imports: &[String],
    prelude: &str,
    earlier: &BTreeSet<String>,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    for dep in imports {
        if !earlier.contains(dep) || dep == prelude || !seen.insert(dep) {
            return Err(VerifyError::InvalidManifest(format!(
                "invalid lean_partitions import {name} -> {dep}: list earlier groups once and omit the implicit prelude"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LeanModuleSpec {
    pub name: String,
    #[serde(default = "default_true")]
    pub emit_olean: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObligationKind {
    RustImpl,
    LeanSpec,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObligationSpec {
    pub id: String,
    pub obligation_kind: ObligationKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub proves_totality: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_pred_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_witness_theorem: Option<String>,
    pub expected_prop_module: String,
    pub expected_prop_name: String,
    pub submitted_theorem: String,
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

/// Check whether a path has a forbidden generated-artifact extension (`.llbc` or `.olean`).
pub(crate) fn is_forbidden_artifact_path(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|lower| lower == "llbc" || lower == "olean")
}

/// Validate a repo-relative path string strictly against its raw spelling and
/// reject absolute paths, `..`, `.`, empty/repeated/trailing separators,
/// backslashes, control characters, `.llbc`, and `.olean` artifacts.
pub fn validate_rel_path(path: &Path, label: &str) -> Result<String> {
    let raw = path.to_str().ok_or_else(|| {
        VerifyError::PathViolation(format!(
            "{label}: path must be valid UTF-8: {}",
            path.display()
        ))
    })?;
    if raw.is_empty() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path must not be empty"
        )));
    }
    if path.is_absolute() || raw.starts_with('/') {
        return Err(VerifyError::PathViolation(format!(
            "{label}: absolute path not allowed: {raw}"
        )));
    }
    if raw.contains('\\') {
        return Err(VerifyError::PathViolation(format!(
            "{label}: backslash separator not allowed: {raw}"
        )));
    }
    if raw.ends_with('/') {
        return Err(VerifyError::PathViolation(format!(
            "{label}: trailing '/' not allowed: {raw}"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(VerifyError::PathViolation(format!(
            "{label}: control character not allowed in {raw:?}"
        )));
    }

    let mut segments = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: empty/repeated path separator not allowed: {raw}"
                )));
            }
            "." => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: dot segment '.' not allowed: {raw}"
                )));
            }
            ".." => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: parent traversal '..' not allowed: {raw}"
                )));
            }
            _ => segments.push(seg),
        }
    }

    if segments.is_empty() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path must not be empty"
        )));
    }

    // Confirm Path::components agrees identically (rejecting Windows prefixes, etc.).
    let mut comp_count = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => comp_count += 1,
            _ => {
                return Err(VerifyError::PathViolation(format!(
                    "{label}: non-canonical path component in {raw}"
                )));
            }
        }
    }
    if comp_count != segments.len() {
        return Err(VerifyError::PathViolation(format!(
            "{label}: non-canonical path spelling {raw}"
        )));
    }

    if let Some(lower) = is_forbidden_artifact_path(path) {
        return Err(VerifyError::PathViolation(format!(
            "{label}: generated artifact '.{lower}' is forbidden as an input: {raw}"
        )));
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
    if let Some(lower) = is_forbidden_artifact_path(&canonical_candidate) {
        return Err(VerifyError::PathViolation(format!(
            "{label}: path {norm:?} resolves to forbidden generated artifact '.{lower}': {}",
            canonical_candidate.display()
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

pub(crate) fn validate_lean_ident(name: &str, label: &str) -> Result<()> {
    if name.is_empty()
        || !name.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
        })
    {
        return Err(VerifyError::InvalidManifest(format!(
            "{label}: invalid Lean identifier {name:?}"
        )));
    }
    Ok(())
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

/// Validate a `lake comparator` JSON configuration: must be a JSON object with
/// string `challenge_module`, string `solution_module`, non-empty string array
/// `theorem_names`, and string array `permitted_axioms` restricted to
/// [`STANDARD_AXIOMS`]. Returns the sorted deduplicated permitted axiom names.
pub fn validate_comparator_config_bytes(bytes: &[u8]) -> Result<Vec<String>> {
    let val: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
        VerifyError::InvalidManifest(format!("comparator.config is not valid JSON: {e}"))
    })?;
    let obj = val.as_object().ok_or_else(|| {
        VerifyError::InvalidManifest("comparator.config must be a JSON object".into())
    })?;
    for key in ["challenge_module", "solution_module"] {
        match obj.get(key).and_then(serde_json::Value::as_str) {
            Some(s) if !s.trim().is_empty() => {}
            _ => {
                return Err(VerifyError::InvalidManifest(format!(
                    "comparator.config missing non-empty string {key:?}"
                )));
            }
        }
    }
    match obj.get("theorem_names").and_then(serde_json::Value::as_array) {
        Some(arr)
            if !arr.is_empty()
                && arr
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())) => {}
        _ => {
            return Err(VerifyError::InvalidManifest(
                "comparator.config theorem_names must be a non-empty array of strings".into(),
            ));
        }
    }
    let axioms_arr = obj
        .get("permitted_axioms")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            VerifyError::InvalidManifest(
                "comparator.config missing permitted_axioms array".into(),
            )
        })?;
    let mut permitted = BTreeSet::new();
    for item in axioms_arr {
        let ax = item.as_str().ok_or_else(|| {
            VerifyError::InvalidManifest(
                "comparator.config permitted_axioms entries must be strings".into(),
            )
        })?;
        if !STANDARD_AXIOMS.contains(&ax) {
            return Err(VerifyError::InvalidManifest(format!(
                "comparator.config permitted_axioms contains non-standard axiom {ax:?}"
            )));
        }
        permitted.insert(ax.to_string());
    }
    Ok(permitted.into_iter().collect())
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

    /// Validate schema, path syntax, duplicates, collisions, and cross-field
    /// invariants without reading the filesystem.
    pub fn validate_structure(&self) -> Result<()> {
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

        let tc_norm = validate_rel_path(&self.toolchain_file, "toolchain_file")?;

        if self.copy_sources.is_empty() {
            return Err(VerifyError::InvalidManifest(
                "copy_sources must contain at least one source file".into(),
            ));
        }

        if self.rust_extract.is_none()
            && self.lean_modules.is_empty()
            && self.audit.is_none()
            && self.comparator.is_none()
        {
            return Err(VerifyError::InvalidManifest(
                "manifest must declare at least one verification step (rust_extract, lean_modules, audit, or comparator)".into(),
            ));
        }

        let mut seen_sources = BTreeSet::new();
        for (idx, src) in self.copy_sources.iter().enumerate() {
            let label = format!("copy_sources[{idx}]");
            let norm = validate_rel_path(src, &label)?;
            if !seen_sources.insert(norm.clone()) {
                return Err(VerifyError::InvalidManifest(format!(
                    "duplicate entry {norm:?} in copy_sources"
                )));
            }
        }

        // Prevent silent overwrite when toolchain_file is materialized as
        // <work_dir>/lean-toolchain from a different file than a copied lean-toolchain.
        let effective_tc_dest = match &work_subdir_norm {
            Some(sub) => format!("{sub}/lean-toolchain"),
            None => "lean-toolchain".to_string(),
        };
        if seen_sources.contains(&effective_tc_dest) && tc_norm != effective_tc_dest {
            return Err(VerifyError::InvalidManifest(format!(
                "toolchain_file {tc_norm:?} conflicts with copy_sources entry {effective_tc_dest:?}"
            )));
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
            for feat in &extract.features {
                if feat.is_empty()
                    || !feat
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(VerifyError::InvalidManifest(format!(
                        "invalid rust_extract.features entry {feat:?}"
                    )));
                }
            }
        }

        let mut seen_modules = BTreeSet::new();
        if let Some(extract) = self
            .rust_extract
            .as_ref()
            .filter(|e| !e.lean_partitions.is_empty() || e.lean_root_imports.is_some())
        {
            let Some(prelude) = extract.lean_partitions.first() else {
                return Err(VerifyError::InvalidManifest(
                    "lean_root_imports requires named lean_partitions".into(),
                ));
            };
            if self.audit.is_none()
                || self.comparator.is_some()
                || self.lean_modules.is_empty()
                || self
                    .lean_modules
                    .iter()
                    .any(|m| !m.emit_olean || m.name.contains('.'))
                || self
                    .negatives
                    .iter()
                    .any(|n| n.file.extension().and_then(|e| e.to_str()) != Some("rs"))
            {
                return Err(VerifyError::InvalidManifest("lean_partitions requires audited flat modules with emit_olean, Rust-only controls and no comparator".into()));
            }
            for (i, group) in extract.lean_partitions.iter().enumerate() {
                let name = &group.module;
                validate_lean_ident(name, "lean_partitions.module")?;
                validate_partition_imports(name, &group.imports, &prelude.module, &seen_modules)?;
                if name.contains('.')
                    || !name.starts_with(|c: char| c.is_ascii_uppercase())
                    || matches!(name.as_str(), "Init" | "Lean" | "Aeneas" | "ProofIndex")
                    || !seen_modules.insert(name.clone())
                    || self
                        .copy_sources
                        .iter()
                        .any(|p| p.file_stem().is_some_and(|s| s == name.as_str()))
                    || (i == 0) != group.through.is_none()
                {
                    return Err(VerifyError::InvalidManifest(format!(
                        "invalid or conflicting lean_partitions entry {i}: {name}"
                    )));
                }
                if let Some(symbol) = &group.through {
                    validate_lean_ident(symbol, "lean_partitions.through")?;
                }
            }
            if let Some(imports) = &extract.lean_root_imports {
                validate_partition_imports(
                    &self.lean_modules[0].name,
                    imports,
                    &prelude.module,
                    &seen_modules,
                )?;
            }
        }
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
            let _ = validate_rel_path(&audit.expected_index, "audit.expected_index")?;
            for ax in &audit.allowed_axioms {
                if !STANDARD_AXIOMS.contains(&ax.as_str()) {
                    return Err(VerifyError::InvalidManifest(format!(
                        "audit.allowed_axioms contains non-standard axiom {ax:?}"
                    )));
                }
            }
            for reserved in [
                "__brain_verify_proof_index.lean",
                "__brain_verify_audit.lean",
            ] {
                let reserved_rel = match &work_subdir_norm {
                    Some(sub) => format!("{sub}/{reserved}"),
                    None => reserved.to_string(),
                };
                if seen_sources.contains(&reserved_rel) {
                    return Err(VerifyError::InvalidManifest(format!(
                        "copy_sources entry {reserved_rel:?} collides with engine audit driver"
                    )));
                }
            }
            for reserved_mod in ["__brain_verify_proof_index", "__brain_verify_audit"] {
                if seen_modules.contains(reserved_mod) || audit.module == reserved_mod {
                    return Err(VerifyError::InvalidManifest(format!(
                        "module name {reserved_mod:?} is reserved for the engine audit driver"
                    )));
                }
            }
        }

        if self.audit.is_some() && self.obligations.is_empty() {
            return Err(VerifyError::InvalidManifest(
                "manifest@2 with [audit] requires at least one [[obligations]] entry".into(),
            ));
        }
        if !self.obligations.is_empty() && self.audit.is_none() {
            return Err(VerifyError::InvalidManifest(
                "manifest@2 with [[obligations]] requires an [audit] section".into(),
            ));
        }

        let mut seen_obligations = BTreeSet::new();
        for (idx, ob) in self.obligations.iter().enumerate() {
            let label = format!("obligations[{idx}]");
            if ob.id.trim().is_empty() {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}.id must not be empty"
                )));
            }
            if !seen_obligations.insert(ob.id.clone()) {
                return Err(VerifyError::InvalidManifest(format!(
                    "duplicate obligation id {:?}",
                    ob.id
                )));
            }
            validate_module_name(&ob.expected_prop_module, &format!("{label}.expected_prop_module"))?;
            let prop_mod_emitted = self
                .lean_modules
                .iter()
                .any(|m| m.name == ob.expected_prop_module && m.emit_olean);
            if !prop_mod_emitted {
                return Err(VerifyError::InvalidManifest(format!(
                    "{label}.expected_prop_module {:?} must be listed in lean_modules with emit_olean=true",
                    ob.expected_prop_module
                )));
            }
            validate_lean_ident(&ob.expected_prop_name, &format!("{label}.expected_prop_name"))?;
            validate_lean_ident(&ob.submitted_theorem, &format!("{label}.submitted_theorem"))?;
            if let Some(sp) = &ob.spec_path {
                let _ = validate_rel_path(sp, &format!("{label}.spec_path"))?;
                if ob.spec_sha256.is_none() {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}.spec_path requires spec_sha256"
                    )));
                }
            }
            if let Some(sha) = &ob.spec_sha256 {
                if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}.spec_sha256 must be 64 hex chars, got {sha:?}"
                    )));
                }
            }
            match ob.obligation_kind {
                ObligationKind::RustImpl => {
                    if self.rust_extract.is_none() {
                        return Err(VerifyError::InvalidManifest(format!(
                            "{label}: obligation_kind=\"rust_impl\" requires [rust_extract]"
                        )));
                    }
                    let sym = ob.target_symbol.as_deref().ok_or_else(|| {
                        VerifyError::InvalidManifest(format!(
                            "{label}: obligation_kind=\"rust_impl\" requires target_symbol"
                        ))
                    })?;
                    validate_lean_ident(sym, &format!("{label}.target_symbol"))?;
                }
                ObligationKind::LeanSpec => {
                    if ob.target_symbol.is_some() {
                        return Err(VerifyError::InvalidManifest(format!(
                            "{label}: obligation_kind=\"lean_spec\" must omit target_symbol"
                        )));
                    }
                }
            }
            if !ob.proves_totality {
                if ob.domain_pred_name.is_some() || ob.domain_witness_theorem.is_some() {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}: domain_pred_name/domain_witness_theorem require proves_totality=true"
                    )));
                }
            } else {
                if ob.obligation_kind != ObligationKind::RustImpl {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}: proves_totality=true requires obligation_kind=\"rust_impl\""
                    )));
                }
                if ob.spec_path.is_none() || ob.spec_sha256.is_none() {
                    return Err(VerifyError::InvalidManifest(format!(
                        "{label}: proves_totality=true requires spec_path and spec_sha256"
                    )));
                }
                match (&ob.domain_pred_name, &ob.domain_witness_theorem) {
                    (Some(dom), Some(wit)) => {
                        validate_lean_ident(dom, &format!("{label}.domain_pred_name"))?;
                        validate_lean_ident(wit, &format!("{label}.domain_witness_theorem"))?;
                    }
                    (None, None) => {}
                    _ => {
                        return Err(VerifyError::InvalidManifest(format!(
                            "{label}: domain_pred_name and domain_witness_theorem must be provided together"
                        )));
                    }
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
            let comp_norm = validate_rel_path(&comp.config, "comparator.config")?;
            if !seen_sources.contains(&comp_norm) {
                return Err(VerifyError::InvalidManifest(format!(
                    "comparator.config {comp_norm:?} must be listed in copy_sources so comparator runs inside the immutable scratch snapshot"
                )));
            }
            let comp_dir = match comp_norm.rsplit_once('/') {
                Some((dir, _)) => dir.to_string(),
                None => String::new(),
            };
            let lakefile_toml = if comp_dir.is_empty() {
                "lakefile.toml".to_string()
            } else {
                format!("{comp_dir}/lakefile.toml")
            };
            let lakefile_lean = if comp_dir.is_empty() {
                "lakefile.lean".to_string()
            } else {
                format!("{comp_dir}/lakefile.lean")
            };
            if !seen_sources.contains(&lakefile_toml) && !seen_sources.contains(&lakefile_lean) {
                return Err(VerifyError::InvalidManifest(format!(
                    "comparator requires {lakefile_toml:?} or {lakefile_lean:?} in copy_sources"
                )));
            }
            let lake_manifest = if comp_dir.is_empty() {
                "lake-manifest.json".to_string()
            } else {
                format!("{comp_dir}/lake-manifest.json")
            };
            if !seen_sources.contains(&lake_manifest) {
                return Err(VerifyError::InvalidManifest(format!(
                    "comparator requires {lake_manifest:?} in copy_sources for Lake's read-only bwrap sandbox"
                )));
            }
            let comp_tc_dest = if comp_dir.is_empty() {
                "lean-toolchain".to_string()
            } else {
                format!("{comp_dir}/lean-toolchain")
            };
            if seen_sources.contains(&comp_tc_dest) && tc_norm != comp_tc_dest {
                return Err(VerifyError::InvalidManifest(format!(
                    "toolchain_file {tc_norm:?} conflicts with comparator lean-toolchain {comp_tc_dest:?}"
                )));
            }
        }

        Ok(())
    }

    /// Collect the deduplicated set of all repo-relative paths referenced by
    /// this manifest (copy_sources, toolchain_file, audit.expected_index, comparator.config).
    pub fn declared_input_paths(&self) -> Result<BTreeSet<String>> {
        let mut paths = BTreeSet::new();
        for src in &self.copy_sources {
            paths.insert(validate_rel_path(src, "copy_sources")?);
        }
        paths.insert(validate_rel_path(&self.toolchain_file, "toolchain_file")?);
        if let Some(audit) = &self.audit {
            paths.insert(validate_rel_path(
                &audit.expected_index,
                "audit.expected_index",
            )?);
        }
        if let Some(comp) = &self.comparator {
            paths.insert(validate_rel_path(&comp.config, "comparator.config")?);
        }
        for ob in &self.obligations {
            if let Some(sp) = &ob.spec_path {
                paths.insert(validate_rel_path(sp, "obligations.spec_path")?);
            }
        }
        Ok(paths)
    }

    /// Validate structure and resolve/read every declared input once from `repo_root`.
    pub fn validate(&self, repo_root: &Path) -> Result<()> {
        self.validate_structure()?;
        let paths = self.declared_input_paths()?;
        let comp_norm = match &self.comparator {
            Some(comp) => Some(validate_rel_path(&comp.config, "comparator.config")?),
            None => None,
        };
        for rel in paths {
            let (abs, norm) = resolve_contained_file(repo_root, Path::new(&rel), "input")?;
            if comp_norm.as_deref() == Some(norm.as_str()) {
                let cfg_bytes = fs::read(&abs)?;
                let _ = validate_comparator_config_bytes(&cfg_bytes)?;
            }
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
