//! Scheduler (§12.2): cadence-spawned short-lived runner agents, guard
//! rails included — per-job timeout, one concurrent job per brain, jitter.
//! The runner command comes from config; each job's prompt is fetched from
//! the toolbox region (skill records imported from skills/jobs/) with a
//! built-in fallback so a bare daemon still schedules.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use brain_core::record::Kind;
use brain_core::store::Snapshot;
use tokio::sync::Mutex;

use crate::state::AppState;

pub fn cadence_duration(cadence: &str) -> Option<Duration> {
    match cadence {
        "hourly" => Some(Duration::from_secs(3600)),
        "daily" | "nightly" => Some(Duration::from_secs(86_400)),
        "weekly" => Some(Duration::from_secs(7 * 86_400)),
        s => s.strip_suffix('s').and_then(|n| n.parse().ok()).map(Duration::from_secs),
    }
}

/// Fetch a job's prompt from the toolbox (§10: job prompts are skill
/// records, topics `toolbox/jobs/<task>`), falling back to a built-in.
pub async fn job_prompt(state: &Arc<AppState>, task: &str) -> String {
    if let Ok(toolbox) = state.registry.get("toolbox").await {
        if let Ok(snap) = toolbox.snapshot().await {
            if let Ok(records) = snap.scan().await {
                if let Some(r) = records.iter().find(|r| {
                    r.kind == Kind::Skill
                        && !r.tombstone
                        && r.topics.iter().any(|t| t == &format!("toolbox/jobs/{task}"))
                }) {
                    return r.body.clone();
                }
            }
        }
    }
    format!(
        "You are braind's {task} maintenance agent. Call the maintenance tool with \
         op=candidates task={task}, judge each candidate per your role, then apply \
         via op=apply (or learn/relearn). Server does mechanics; you do judgment (§12.1)."
    )
}

/// Spawn one job run: substitute {prompt} into the runner argv, enforce the
/// wall-clock timeout, capture the outcome for the report.
pub async fn run_job(
    runner: &[String],
    prompt: &str,
    timeout: Duration,
) -> std::io::Result<(bool, String)> {
    if runner.is_empty() {
        return Ok((false, "no runner configured".into()));
    }
    let argv: Vec<String> = runner.iter().map(|a| a.replace("{prompt}", prompt)).collect();
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let child = cmd.spawn()?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )),
        Ok(Err(e)) => Err(e),
        Err(_) => Ok((false, "timeout".into())),
    }
}

/// The cron loop: one tokio task per configured job. Guard rails: per-brain
/// mutex (jobs take the same write path as everyone else, MRSW preserved),
/// jitter, timeout. Runs until the daemon exits.
pub fn spawn(state: Arc<AppState>) {
    let brain_locks: Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>> = Default::default();
    for (name, job) in state.config.maintenance.jobs.clone() {
        let Some(period) = cadence_duration(&job.cadence) else {
            tracing::warn!(job = %name, cadence = %job.cadence, "unparseable cadence; skipping");
            continue;
        };
        let state = Arc::clone(&state);
        let locks = Arc::clone(&brain_locks);
        let runner = state.config.maintenance.runner.clone();
        tokio::spawn(async move {
            // Jitter to avoid thundering herds (§12.2).
            let jitter = Duration::from_millis((std::process::id() as u64 % 997) * 3);
            tokio::time::sleep(jitter).await;
            let mut tick = tokio::time::interval(period);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let brains = match job.brains.as_str() {
                    "*" | "active-projects" | "active-today" => state.registry.list().await,
                    specific => vec![specific.to_string()],
                };
                for brain in brains {
                    let lock = {
                        let mut map = locks.lock().await;
                        Arc::clone(map.entry(brain.clone()).or_default())
                    };
                    let _guard = lock.lock().await; // one job per brain at a time
                    let prompt = format!(
                        "{}\n\nTarget brain: {brain}.",
                        job_prompt(&state, &name).await
                    );
                    match run_job(&runner, &prompt, Duration::from_secs(600)).await {
                        Ok((ok, out)) => {
                            write_report(&state, &brain, &name, ok, &out);
                        }
                        Err(e) => tracing::warn!(job = %name, %brain, "runner failed: {e}"),
                    }
                }
            }
        });
    }
}

/// §12.4: per-run markdown report under the brain's reports/ dir.
fn write_report(state: &Arc<AppState>, brain: &str, job: &str, ok: bool, output: &str) {
    let dir = state.home.join("brains").join(brain).join("reports");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{}-{job}.md", chrono::Utc::now().format("%Y-%m-%dT%H-%M-%SZ")));
    let body = format!(
        "# {job} on {brain}\n\n- outcome: {}\n- at: {}\n\n## Runner output\n\n```\n{output}\n```\n",
        if ok { "ok" } else { "failed" },
        chrono::Utc::now().to_rfc3339(),
    );
    let _ = std::fs::write(path, body);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadences_parse() {
        assert_eq!(cadence_duration("hourly"), Some(Duration::from_secs(3600)));
        assert_eq!(cadence_duration("nightly"), Some(Duration::from_secs(86_400)));
        assert_eq!(cadence_duration("weekly"), Some(Duration::from_secs(604_800)));
        assert_eq!(cadence_duration("5s"), Some(Duration::from_secs(5)));
        assert_eq!(cadence_duration("sometimes"), None);
    }

    #[tokio::test]
    async fn runner_substitutes_prompt_and_times_out() {
        let (ok, out) = run_job(
            &["sh".into(), "-c".into(), "echo ran: {prompt}".into()],
            "the-prompt",
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(ok);
        assert_eq!(out, "ran: the-prompt");

        let (ok, out) = run_job(
            &["sh".into(), "-c".into(), "sleep 5".into()],
            "x",
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        assert!(!ok);
        assert_eq!(out, "timeout");
    }
}
