//! The pinned BEFORE inputs (`pinned-before-inputs.json`). Field names are the
//! real ones: agents_sha256, model, effort, approval_policy, sandbox_mode and
//! skills.{files, aggregate_sha256}. A malformed pin refuses: it cannot certify
//! a result comparable to BEFORE.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::fingerprint::{aggregate, sha256_hex, DANGLING};

pub struct Pin {
    /// sha256 of the pin file's bytes (recorded in prepared.json).
    pub sha256: String,
    pub agents_sha256: String,
    pub model: String,
    pub effort: String,
    pub approval_policy: String,
    pub sandbox_mode: String,
    pub skills_files: BTreeMap<String, String>,
    pub skills_aggregate: String,
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn text<'a>(v: &'a Value, key: &str, problems: &mut Vec<String>) -> &'a str {
    match v.get(key).and_then(Value::as_str) {
        Some(s) if !s.is_empty() => s,
        _ => {
            problems.push(format!("{key} (non-empty string)"));
            ""
        }
    }
}

pub fn load(path: &Path) -> Result<Pin, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("refusing: pin file {} cannot be read ({e})", path.display()))?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "refusing: pin file {} is not valid JSON ({e})",
            path.display()
        )
    })?;
    let mut problems = Vec::new();
    let agents = text(&v, "agents_sha256", &mut problems);
    if !is_sha256(agents) {
        problems.push("agents_sha256 (64-hex sha256)".into());
    }
    let model = text(&v, "model", &mut problems);
    let effort = text(&v, "effort", &mut problems);
    let approval = text(&v, "approval_policy", &mut problems);
    let sandbox = text(&v, "sandbox_mode", &mut problems);
    let skills = v.get("skills");
    let agg = skills
        .and_then(|s| s.get("aggregate_sha256"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !is_sha256(agg) {
        problems.push("skills.aggregate_sha256 (64-hex sha256)".into());
    }
    let mut files = BTreeMap::new();
    match skills
        .and_then(|s| s.get("files"))
        .and_then(Value::as_object)
    {
        None => problems.push("skills.files (map of path -> sha256/UNREADABLE)".into()),
        Some(map) => {
            for (rel, val) in map {
                match val.as_str() {
                    Some(s) if is_sha256(s) || s == DANGLING => {
                        files.insert(rel.clone(), s.to_string());
                    }
                    _ => problems.push(format!("skills.files[{rel}] (sha256 or {DANGLING})")),
                }
            }
        }
    }
    if problems.is_empty() && aggregate(&files) != agg {
        problems.push("skills.aggregate_sha256 (must be the aggregate of skills.files)".into());
    }
    if problems.is_empty() {
        let count = skills
            .and_then(|s| s.get("file_count"))
            .and_then(Value::as_u64);
        if count.is_some_and(|n| n as usize != files.len()) {
            problems.push("skills.file_count (!= len(skills.files))".into());
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "refusing: pin file {} is incomplete or inconsistent: {}",
            path.display(),
            problems.join(", ")
        ));
    }
    Ok(Pin {
        sha256: sha256_hex(&bytes),
        agents_sha256: agents.into(),
        model: model.into(),
        effort: effort.into(),
        approval_policy: approval.into(),
        sandbox_mode: sandbox.into(),
        skills_files: files,
        skills_aggregate: agg.into(),
    })
}
