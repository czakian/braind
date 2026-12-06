//! `codex-matched observe` (contract part 5, plan/braind-hooks item 70):
//! read-only, producer-bound pointer counts over one rollout. Never creates a
//! scratch, never claims, never writes a file.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use crate::fingerprint::{sha256_file, sha256_hex};
use crate::hookstage;

const STDIN: &[u8] = br#"{"hook_event_name":"SessionStart","source":"startup"}"#;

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
        let bin = resolve_first_word(label, &words[0])?;
        let file_sha256 = sha256_file(&bin)?;
        let pointer = probe_producer(label, &bin, &words[1..])?;
        let pointer_sha256 = sha256_hex(pointer.as_bytes());
        if let Some(prev) = seen.insert(pointer_sha256.clone(), label.clone()) {
            return Err(format!(
                "refusing: producers {prev:?} and {label:?} equal pointer_sha256 {pointer_sha256}"
            ));
        }
        rows.push(json!({
            "label": label, "command": command, "file_sha256": file_sha256,
            "pointer_sha256": pointer_sha256, "n": hookstage::delivery_count(&canon, &pointer),
        }));
    }

    serde_json::to_string(&json!({
        "rollout": shown, "rollout_sha256": rollout_sha256,
        "slots_total": count_slots(&text), "producers": rows,
    }))
    .map_err(|e| e.to_string())
}

fn resolve_first_word(label: &str, word: &str) -> Result<PathBuf, String> {
    let fail = |why: String| format!("refusing: producer {label:?} {why}");
    let cand = if word.contains('/') {
        PathBuf::from(word)
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|d| d.join(word))
            .find(|c| {
                fs::metadata(c).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .ok_or_else(|| fail(format!("executable {word:?} not on PATH")))?
    };
    let resolved = fs::canonicalize(&cand).map_err(|e| fail(format!("{}: {e}", cand.display())))?;
    if !fs::metadata(&resolved).is_ok_and(|m| m.is_file()) {
        return Err(fail(format!("{} is not a file", resolved.display())));
    }
    Ok(resolved)
}

fn probe_producer(label: &str, bin: &Path, args: &[String]) -> Result<String, String> {
    let fail = |why: String| format!("refusing: producer {label:?} {why}");
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| fail(format!("cannot run {}: {e}", bin.display())))?;
    let _ = child
        .stdin
        .take()
        .ok_or_else(|| fail("no stdin".into()))?
        .write_all(STDIN);
    let out = child.wait_with_output().map_err(|e| fail(e.to_string()))?;
    if !out.status.success() {
        return Err(fail(format!("exited {:?}", out.status.code())));
    }
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| fail(format!("printed unparsable output ({e})")))?;
    match v["hookSpecificOutput"]["additionalContext"].as_str() {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(fail("printed no additionalContext".into())),
    }
}

/// Every top-level developer `hooks.additional_context` slot, whatever its text.
fn count_slots(text: &str) -> usize {
    let mut total = 0;
    for v in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        let p = &v["payload"];
        if v["type"] != "response_item" || p["type"] != "message" || p["role"] != "developer" {
            continue;
        }
        let kinds =
            p["internal_chat_message_metadata_passthrough"]["content_item_kinds"].as_array();
        for (i, kind) in kinds.into_iter().flatten().enumerate() {
            if kind == "hooks.additional_context" && p["content"][i]["text"].is_string() {
                total += 1;
            }
        }
    }
    total
}
