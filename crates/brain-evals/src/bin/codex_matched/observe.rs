//! `codex-matched observe` (contract part 5, plan/braind-hooks item 70):
//! read-only, producer-bound pointer counts over one rollout. Never creates a
//! scratch, never claims, never writes a file.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use crate::fingerprint::{sha256_file, sha256_hex};
use crate::hookstage;

pub struct Args {
    pub rollout: PathBuf,
    pub producers: Vec<(String, String)>,
}

pub fn run(args: &Args) -> Result<String, String> {
    if args.producers.is_empty() {
        return Err("refusing: observe requires at least one --producer LABEL=COMMAND".into());
    }
    let mut labels = HashSet::new();
    for (label, _) in &args.producers {
        if !labels.insert(label.as_str()) {
            return Err(format!("refusing: duplicate producer label {label:?}"));
        }
    }

    let r = &args.rollout;
    let shown = r.display().to_string();
    let rerr = |why: &str| format!("refusing: rollout {shown} {why}");
    let is_zst = |p: &Path| p.to_string_lossy().ends_with(".zst");
    if is_zst(r) {
        return Err(rerr("is compressed (.zst)"));
    }
    let canon =
        fs::canonicalize(r).map_err(|e| rerr(&format!("is missing or unreadable ({e})")))?;
    if is_zst(&canon) {
        return Err(rerr("resolves to .zst"));
    }
    if !fs::metadata(&canon).is_ok_and(|m| m.is_file()) {
        return Err(rerr("is not a regular file"));
    }
    let bytes = fs::read(&canon).map_err(|e| rerr(&format!("cannot be read ({e})")))?;
    let rollout_sha256 = sha256_hex(&bytes);
    let text = String::from_utf8(bytes).map_err(|_| rerr("is not UTF-8"))?;

    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut rows = Vec::with_capacity(args.producers.len());
    for (label, command) in &args.producers {
        let words = shlex::split(command)
            .filter(|w| !w.is_empty())
            .ok_or_else(|| {
                format!("refusing: producer {label:?} command {command:?} unparsable")
            })?;
        let bin = hookstage::resolve_executable(Path::new(&words[0]))
            .and_then(|p| fs::canonicalize(&p).map_err(|e| format!("{}: {e}", p.display())))
            .map_err(|why| format!("refusing: producer {label:?} {why}"))?;
        let file_sha256 = sha256_file(&bin)?;
        let mut cmd = Command::new(&bin);
        cmd.args(&words[1..]);
        let pointer =
            hookstage::probe_additional_context(&mut cmd, &format!("producer {label:?}"))?;
        let pointer_sha256 = sha256_hex(pointer.as_bytes());
        if let Some(prev) = seen.insert(pointer_sha256.clone(), label.clone()) {
            return Err(format!(
                "refusing: producers {prev:?} and {label:?} equal pointer_sha256 {pointer_sha256}"
            ));
        }
        rows.push(json!({
            "label": label, "command": command, "file_sha256": file_sha256,
            "pointer_sha256": pointer_sha256, "n": hookstage::count_hook_slots(&text, Some(&pointer)),
        }));
    }

    serde_json::to_string(&json!({
        "rollout": shown, "rollout_sha256": rollout_sha256,
        "slots_total": hookstage::count_hook_slots(&text, None), "producers": rows,
    }))
    .map_err(|e| e.to_string())
}
