//! The frozen probe (contract part 3; run_arm.py probe command ~5420,
//! probe_view_eligible_root_files 3485). It ALWAYS runs, through
//! `std::process::Command`, over a probe HOME that links ONLY the mapped
//! rollouts. T/L/Z and primary-root eligibility come only from the probe's own
//! sessions.csv, joined on session_id == thread_id.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub struct Probed {
    /// thread_id -> the probe row.
    pub rows: HashMap<String, Row>,
    pub command: String,
}

#[derive(Clone, Copy)]
pub struct Row {
    /// decoded, eligible and a primary root (not a subagent).
    pub eligible: bool,
    pub subagent: bool,
}

/// Link the mapped rollouts into DIR/probe-home/.codex/sessions and run the
/// frozen probe over the arm's date window. A probe that fails to run leaves
/// `rows` empty: every task is then `unverified`, never silently eligible.
pub fn run(
    scratch: &Path,
    mapped: &[PathBuf],
    probe_py: &Path,
    start: &str,
    end: &str,
) -> Result<Probed, String> {
    let home = scratch.join("probe-home");
    let sessions = home.join(".codex/sessions");
    fs::create_dir_all(&sessions).map_err(|e| format!("create {}: {e}", sessions.display()))?;
    for rollout in mapped {
        let name = rollout.file_name().ok_or("rollout without a file name")?;
        symlink(rollout, sessions.join(name))
            .map_err(|e| format!("link {}: {e}", rollout.display()))?;
    }
    let out_dir = scratch.join("probe-out");
    let command = format!(
        "HOME={} python3 {} --harness codex --start {start} --end {end} --out {}",
        home.display(),
        probe_py.display(),
        out_dir.display()
    );
    let log = fs::File::create(scratch.join("probe.log")).map_err(|e| e.to_string())?;
    let ran = Command::new("python3")
        .arg(probe_py)
        .args([
            "--harness",
            "codex",
            "--start",
            start,
            "--end",
            end,
            "--out",
        ])
        .arg(&out_dir)
        .env("HOME", &home)
        .current_dir(scratch)
        .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .stderr(Stdio::from(log))
        .status();
    let rows = match ran {
        Ok(s) if s.success() => read_rows(&out_dir.join("sessions.csv")).unwrap_or_default(),
        _ => HashMap::new(),
    };
    Ok(Probed { rows, command })
}

fn read_rows(csv_path: &Path) -> Result<HashMap<String, Row>, String> {
    let mut rd = csv::Reader::from_path(csv_path).map_err(|e| e.to_string())?;
    let headers = rd.headers().map_err(|e| e.to_string())?.clone();
    let col = |name: &str| headers.iter().position(|h| h == name);
    let (Some(sid), Some(dec), Some(sub), Some(eli)) = (
        col("session_id"),
        col("decode_status"),
        col("subagent"),
        col("eligible"),
    ) else {
        return Err("sessions.csv lacks the expected columns".into());
    };
    let mut rows = HashMap::new();
    for rec in rd.records() {
        let rec = rec.map_err(|e| e.to_string())?;
        let subagent = &rec[sub] == "True";
        let eligible = rec[dec].starts_with("decoded") && &rec[eli] == "True" && !subagent;
        rows.entry(rec[sid].to_string())
            .or_insert(Row { eligible, subagent });
    }
    Ok(rows)
}
