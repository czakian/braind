//! `codex-matched report --scratch DIR`: render DIR/results.json as
//! DIR/RESULTS-<arm>.md, including the per-task hook_delivery column.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn cell(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn render(results: &Value) -> Result<(String, String), String> {
    if results["schema"] != "codex-matched/results@2" {
        return Err("results.json is not schema codex-matched/results@2".into());
    }
    let arm = results["arm"]
        .as_str()
        .ok_or("results.json has no arm")?
        .to_string();
    if arm.is_empty()
        || !arm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(format!("arm label {arm:?} cannot name a report file"));
    }
    let mut md = format!("# codex-matched results: {arm}\n\n");
    for (label, key) in [
        ("model", "model"),
        ("effort", "effort"),
        ("codex", "codex_version"),
        ("arm_status", "arm_status"),
        ("sample_status", "sample_status"),
        ("bypass_hook_trust", "bypass_hook_trust"),
    ] {
        let _ = writeln!(md, "- {label}: {}", cell(&results[key]));
    }
    let _ = writeln!(
        md,
        "- hook_stage: {}",
        cell(&results["hook_stage"]["braind_command"])
    );
    let _ = writeln!(
        md,
        "- stop_command: {}",
        cell(&results["hook_stage"]["stop_command"])
    );
    let _ = writeln!(
        md,
        "- stop_ledger_lines: {}",
        cell(&results["stop_ledger_lines"])
    );
    let _ = writeln!(
        md,
        "- braind sha256: {}",
        cell(&results["braind"]["sha256"])
    );
    let _ = writeln!(
        md,
        "- layer: {}",
        cell(&results["layer"]["aggregate_sha256"])
    );
    let _ = writeln!(md, "- probe: `{}`", cell(&results["probe_command"]));
    for (id, why) in results["insufficient_sample_tasks"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let _ = writeln!(md, "- insufficient: {id} ({})", cell(why));
    }
    md.push_str(
        "\n| task | stratum | family | exit | sec | check | probe_eligible | hook_delivery | stop_blocks | in | out |\n\
         |---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for t in results["tasks"]
        .as_array()
        .ok_or("results.json has no tasks")?
    {
        let _ = writeln!(
            md,
            "| {}-{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            cell(&t["id"]),
            cell(&t["slug"]),
            cell(&t["stratum"]),
            cell(&t["family"]),
            cell(&t["codex_exit"]),
            cell(&t["seconds"]),
            cell(&t["check_pass"]),
            cell(&t["probe_eligible"]),
            cell(&t["hook_delivery"]),
            cell(&t["stop_blocks"]),
            cell(&t["usage"]["input_tokens"]),
            cell(&t["usage"]["output_tokens"]),
        );
    }
    Ok((arm, md))
}

pub fn run(scratch: &Path) -> Result<PathBuf, String> {
    let path = scratch.join("results.json");
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let results: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let (arm, md) = render(&results)?;
    let out = scratch.join(format!("RESULTS-{arm}.md"));
    fs::write(&out, md).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok(out)
}
