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
/// wall-clock timeout, capture the outcome for the report. `envs` carries
/// the scoped token (§7.3) — env, not argv, so it never shows in `ps`.
pub async fn run_job(
    runner: &[String],
    prompt: &str,
    timeout: Duration,
    envs: &[(String, String)],
) -> std::io::Result<(bool, String)> {
    if runner.is_empty() {
        return Ok((false, "no runner configured".into()));
    }
    let argv: Vec<String> = runner.iter().map(|a| a.replace("{prompt}", prompt)).collect();
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    // Timed-out runners must die with the dropped wait future, not linger.
    cmd.kill_on_drop(true);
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

/// One pass over the harvest queue (§10.1): hooks enqueue
/// `{session_id, transcript_path, trigger, ts}` JSON files under
/// `state/harvest/pending/`; each becomes a short-lived scoped runner.
/// pending → done (success) / failed (anything else). A dropped request
/// costs nothing — dream re-reads the day's transcripts as the backstop.
pub async fn process_harvest_once(state: &Arc<AppState>, runner: &[String]) -> usize {
    let base = state.home.join("state").join("harvest");
    let (pending, done, failed) = (base.join("pending"), base.join("done"), base.join("failed"));
    for d in [&pending, &done, &failed] {
        let _ = std::fs::create_dir_all(d);
    }
    let move_to = |from: &std::path::Path, dir: &std::path::Path| {
        if let Some(name) = from.file_name() {
            let _ = std::fs::rename(from, dir.join(name));
        }
    };
    let mut processed = 0;
    let Ok(entries) = std::fs::read_dir(&pending) else { return 0 };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(req) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            move_to(&path, &failed);
            continue;
        };
        if runner.is_empty() {
            // No runner configured: leave the queue for the dream backstop.
            return processed;
        }
        let session_id = req.get("session_id").and_then(|v| v.as_str()).unwrap_or("");
        let transcript = req.get("transcript_path").and_then(|v| v.as_str()).unwrap_or("");
        let trigger = req.get("trigger").and_then(|v| v.as_str()).unwrap_or("stop");
        // Scope = the session's attach set when it is still known (§7.3);
        // otherwise the configured default attach set.
        let brains = match state.session_peek(session_id).await {
            Some(s) => s.brains,
            None => state.config.defaults.attach.clone(),
        };
        if brains.is_empty() {
            move_to(&path, &failed);
            continue;
        }
        let prompt = format!(
            "{}\n\nHarvest request: session {session_id}, trigger {trigger}, transcript {transcript}. \
             Attach brains {brains:?} and write durable insights to {target}.",
            job_prompt(state, "harvest").await,
            target = brains[0],
        );
        let timeout = Duration::from_secs(600);
        let token = state
            .mint_job_token("harvest", brains.clone(), timeout + Duration::from_secs(300))
            .await;
        let envs = [("BRAIND_TOKEN".to_string(), token)];
        match run_job(runner, &prompt, timeout, &envs).await {
            Ok((true, out)) => {
                write_report(state, &brains[0], "harvest", true, &out);
                move_to(&path, &done);
            }
            Ok((false, out)) => {
                write_report(state, &brains[0], "harvest", false, &out);
                move_to(&path, &failed);
            }
            Err(e) => {
                tracing::warn!("harvest runner failed: {e}");
                move_to(&path, &failed);
            }
        }
        processed += 1;
    }
    processed
}

/// The cron loop: one tokio task per configured job. Guard rails: per-brain
/// mutex (jobs take the same write path as everyone else, MRSW preserved),
/// jitter, timeout. Runs until the daemon exits.
pub fn spawn(state: Arc<AppState>) {
    // Harvest watcher (§10.1): drain the hook-enqueued queue every minute.
    {
        let state = Arc::clone(&state);
        let runner = state.config.maintenance.runner.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                process_harvest_once(&state, &runner).await;
            }
        });
    }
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
                    let timeout = Duration::from_secs(600);
                    // Scoped token (§7.3): this run touches this brain only.
                    let token = state
                        .mint_job_token(&name, vec![brain.clone()], timeout + Duration::from_secs(300))
                        .await;
                    let envs = [("BRAIND_TOKEN".to_string(), token)];
                    match run_job(&runner, &prompt, timeout, &envs).await {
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
            &[],
        )
        .await
        .unwrap();
        assert!(ok);
        assert_eq!(out, "ran: the-prompt");

        let (ok, out) = run_job(
            &["sh".into(), "-c".into(), "sleep 5".into()],
            "x",
            Duration::from_millis(100),
            &[],
        )
        .await
        .unwrap();
        assert!(!ok);
        assert_eq!(out, "timeout");
    }
}
