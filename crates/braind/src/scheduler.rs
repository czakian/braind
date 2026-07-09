//! Scheduler (§12.2): cadence-spawned short-lived runner agents, guard
//! rails included — per-job timeout, one concurrent job per brain, jitter.
//! The runner command comes from config; each job's prompt is fetched from
//! the toolbox region (skill records imported from skills/jobs/) with a
//! built-in fallback so a bare daemon still schedules.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use brain_core::brain::Brain;
use brain_core::config::BrainScope;
use brain_core::record::Kind;
use brain_core::store::Snapshot;
use chrono::{DateTime, Utc};
use tokio::sync::Mutex;

use crate::state::AppState;

pub fn cadence_duration(cadence: &str) -> Option<Duration> {
    match cadence {
        "hourly" => Some(Duration::from_secs(3600)),
        "daily" | "nightly" => Some(Duration::from_secs(86_400)),
        "weekly" => Some(Duration::from_secs(7 * 86_400)),
        s => s
            .strip_suffix('s')
            .and_then(|n| n.parse().ok())
            .map(Duration::from_secs),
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
                        && r.topics
                            .iter()
                            .any(|t| t == &format!("toolbox/jobs/{task}"))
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
///
/// {prompt} is whole-element only: an argv element equal to "{prompt}" is
/// replaced by the prompt; an element merely *containing* it is a config
/// error and the job is refused. Substring substitution would splice
/// toolbox-record-derived prompt text into a runner like
/// `["sh","-c","claude -p '{prompt}'"]` — record content executing in a shell.
pub async fn run_job(
    runner: &[String],
    prompt: &str,
    timeout: Duration,
    envs: &[(String, String)],
) -> std::io::Result<(bool, String)> {
    if runner.is_empty() {
        return Ok((false, "no runner configured".into()));
    }
    if let Some(bad) = runner
        .iter()
        .find(|a| a.contains("{prompt}") && a.as_str() != "{prompt}")
    {
        tracing::error!(
            element = %bad,
            "runner argv embeds {{prompt}} inside a larger element; refusing to spawn — \
             fix the runner config to exec-style argv with a standalone \"{{prompt}}\" element"
        );
        return Ok((
            false,
            "runner config error: {prompt} must be a whole argv element (exec-style argv)".into(),
        ));
    }
    let argv: Vec<String> = runner
        .iter()
        .map(|a| {
            if a.as_str() == "{prompt}" {
                prompt.to_string()
            } else {
                a.clone()
            }
        })
        .collect();
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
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

/// §1c: a per-run MCP client config pointing the `brains` server at the local
/// daemon with a *scoped job token* — so the runner writes inside its grant
/// with `actor.job` set, instead of riding the host-token server install.sh
/// registered (which auths as `AuthLevel::Full`, unscoped, no `actor.job`).
/// 0600 (the bearer token is a credential); auto-removed when the handle drops.
fn write_job_mcp_config(port: u16, token: &str) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write;
    let cfg = serde_json::json!({
        "mcpServers": {
            "brains": {
                "type": "http",
                "url": format!("http://127.0.0.1:{port}/mcp"),
                "headers": { "Authorization": format!("Bearer {token}") },
            }
        }
    });
    let mut f = tempfile::Builder::new()
        .prefix("braind-run-")
        .suffix(".json")
        .tempfile()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(f.path(), std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(cfg.to_string().as_bytes())?;
    f.flush()?;
    Ok(f)
}

/// Run one runner with its brains server scoped to `token` (§1c): write the
/// per-run MCP config, append `--mcp-config <file> --strict-mcp-config` so the
/// registered host-token server is ignored, then run. The temp config lives
/// until this returns, then drops (removed even on error/timeout).
async fn run_scoped_job(
    state: &Arc<AppState>,
    runner: &[String],
    prompt: &str,
    timeout: Duration,
    token: &str,
) -> std::io::Result<(bool, String)> {
    if runner.is_empty() {
        return Ok((false, "no runner configured".into()));
    }
    let cfg = write_job_mcp_config(state.config.daemon.port, token)?;
    let mut argv = runner.to_vec();
    argv.push("--mcp-config".into());
    argv.push(cfg.path().to_string_lossy().into_owned());
    argv.push("--strict-mcp-config".into());
    // Also in env for shell runners that read $BRAIND_TOKEN; the MCP config is
    // the load-bearing path for `claude`.
    let envs = [("BRAIND_TOKEN".to_string(), token.to_string())];
    run_job(&argv, prompt, timeout, &envs).await
    // cfg drops here → the 0600 temp file is removed.
}

/// §1b: resolve a job's brain selector to concrete targets, always removing the
/// configured `exclude` set (applied to *every* selector, not just `*`). `*` =
/// every brain; `active-today` = brains with a live record updated <24h ago;
/// `active-projects` = project-scope brains active in the last 7d. There is no
/// session-enumeration API (only `session_peek`), so "active" is live-record
/// recency.
async fn resolve_targets(state: &Arc<AppState>, selector: &str) -> Vec<String> {
    let exclude = &state.config.maintenance.exclude;
    let kept = |name: &String| !exclude.iter().any(|e| e == name);
    let selected: Vec<String> = match selector {
        "*" => state.registry.list().await,
        "active-today" => active_brains(state, chrono::Duration::hours(24), false).await,
        "active-projects" => active_brains(state, chrono::Duration::days(7), true).await,
        specific => vec![specific.to_string()],
    };
    selected.into_iter().filter(kept).collect()
}

/// Brains with a live record updated within `window`; `project_only` narrows to
/// project-scope brains (active-projects vs active-today, §1b).
async fn active_brains(
    state: &Arc<AppState>,
    window: chrono::Duration,
    project_only: bool,
) -> Vec<String> {
    let cutoff = Utc::now() - window;
    let mut out = Vec::new();
    for name in state.registry.list().await {
        let Ok(brain) = state.registry.get(&name).await else {
            continue;
        };
        if project_only && brain.config.scope != BrainScope::Project {
            continue;
        }
        if let Some(latest) = newest_live_update(&brain).await {
            if latest >= cutoff {
                out.push(name);
            }
        }
    }
    out
}

/// The standalone evidence brain every job journals its decision into (§3).
const AUDIT_BRAIN: &str = "maintenance-audit";

/// The write grant for a job run: the target brain, plus `maintenance-audit`
/// when it exists and isn't the target itself (§3 two-brain token). Set
/// membership in `scope_permits` (mcp.rs) then permits writes to both, and a
/// `maintenance-audit:ulid` ref for inner-agent self-correction.
async fn audit_grant(state: &Arc<AppState>, target: &str) -> Vec<String> {
    let mut grant = vec![target.to_string()];
    if target != AUDIT_BRAIN && state.registry.get(AUDIT_BRAIN).await.is_ok() {
        grant.push(AUDIT_BRAIN.to_string());
    }
    grant
}

/// Standing instruction appended to every runner prompt when the audit brain is
/// in scope (§3): journal exactly one decision record so the overseer can
/// measure the job. Record refs are *links*, never evidence.
fn audit_directive(job: &str, brain: &str) -> String {
    format!(
        "\n\n---\nAfter you finish — whether or not you changed anything — journal exactly one \
         decision record to the audit brain so the overseer can measure this job:\n\
         `learn {{ brain: \"{AUDIT_BRAIN}\", kind: \"decision\", \
         topics: [\"maintenance/journal/{job}\"], title: \"{job} on {brain}: <verdict>\", \
         body: \"<candidates seen, applied vs rejected, and the mechanism-why>\", \
         links: [ {{ rel: \"requires\", to: \"{brain}:<ulid>\" }}, … one per record you \
         wrote, relearned, or tombstoned ] }}`.\n\
         Record references go in `links` (rel requires/see_also/contradicts), NEVER in \
         evidence — evidence is only file/command/url/notebook/transcript. If you changed \
         nothing, still journal the null result with an empty `links` list."
    )
}

/// The newest `updated_at` among a brain's live records (§1b recency measure).
async fn newest_live_update(brain: &Brain) -> Option<DateTime<Utc>> {
    let snap = brain.snapshot().await.ok()?;
    let records = snap.scan().await.ok()?;
    records
        .iter()
        .filter(|r| !r.tombstone && r.superseded_by.is_none())
        .map(|r| r.updated_at)
        .max()
}

fn last_run_path(state: &Arc<AppState>, job: &str) -> std::path::PathBuf {
    state
        .home
        .join("state")
        .join("maintenance")
        .join(format!("{job}.last"))
}

/// §1d: is `job` due? (Missing/unparseable ledger = due; a future timestamp —
/// clock skew — is treated as just-run.) Guards the immediate first `interval`
/// tick and the re-fire-every-restart herd: `tokio::interval` has no memory, so
/// without this every enabled job re-runs on every daemon restart.
fn job_is_due(state: &Arc<AppState>, job: &str, period: Duration) -> bool {
    let Ok(raw) = std::fs::read_to_string(last_run_path(state, job)) else {
        return true;
    };
    let Ok(last) = DateTime::parse_from_rfc3339(raw.trim()) else {
        return true;
    };
    match Utc::now()
        .signed_duration_since(last.with_timezone(&Utc))
        .to_std()
    {
        Ok(elapsed) => elapsed >= period,
        Err(_) => false, // last_run in the future → not due
    }
}

/// Persist a job's last-run timestamp after a pass (§1d). A write failure
/// means the job re-fires on the next tick/restart — worth a warning, not
/// an abort.
fn record_job_run(state: &Arc<AppState>, job: &str) {
    let path = last_run_path(state, job);
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            tracing::warn!(%job, dir = %dir.display(), "creating maintenance state dir: {e}");
        }
    }
    if let Err(e) = std::fs::write(&path, Utc::now().to_rfc3339()) {
        tracing::warn!(%job, path = %path.display(), "persisting last-run ledger: {e}");
    }
}

/// One-job-per-brain lock map (§12.2 guard rail), shared between the cron
/// loop and the harvest watcher so their runners never race on a brain.
type JobLocks = Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>;

async fn job_lock(locks: &JobLocks, brain: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = {
        let mut map = locks.lock().await;
        Arc::clone(map.entry(brain.to_string()).or_default())
    };
    lock.lock_owned().await
}

/// One pass over the harvest queue (§10.1): hooks enqueue
/// `{session_id, transcript_path, trigger, ts}` JSON files under
/// `state/harvest/pending/`; each becomes a short-lived scoped runner.
/// pending → done (success) / failed (anything else). A dropped request
/// costs nothing — dream re-reads the day's transcripts as the backstop.
///
/// Standalone entry (tests, one-shot drains) — a fresh lock map per call.
/// The daemon path goes through `spawn`, which shares one lock map between
/// this queue and the cron jobs.
pub async fn process_harvest_once(state: &Arc<AppState>, runner: &[String]) -> usize {
    process_harvest_locked(state, runner, &Default::default()).await
}

async fn process_harvest_locked(
    state: &Arc<AppState>,
    runner: &[String],
    locks: &JobLocks,
) -> usize {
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
    let Ok(entries) = std::fs::read_dir(&pending) else {
        return 0;
    };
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
        let transcript = req
            .get("transcript_path")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let trigger = req
            .get("trigger")
            .and_then(|v| v.as_str())
            .unwrap_or("stop");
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
        let target = brains[0].clone();
        let mut prompt = format!(
            "{}\n\nHarvest request: session {session_id}, trigger {trigger}, transcript {transcript}. \
             Attach brains {brains:?} and write durable insights to {target}.",
            job_prompt(state, "harvest").await,
        );
        // §3 two-brain grant: the session's attach set + maintenance-audit.
        let mut grant = brains.clone();
        if target != AUDIT_BRAIN
            && !grant.iter().any(|b| b == AUDIT_BRAIN)
            && state.registry.get(AUDIT_BRAIN).await.is_ok()
        {
            grant.push(AUDIT_BRAIN.to_string());
            prompt.push_str(&audit_directive("harvest", &target));
        }
        let timeout = Duration::from_secs(600);
        // Same one-runner-per-brain rail as the cron loop.
        let _guard = job_lock(locks, &target).await;
        let token = state
            .mint_job_token("harvest", grant, timeout + Duration::from_secs(300))
            .await;
        match run_scoped_job(state, runner, &prompt, timeout, &token).await {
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
    let brain_locks: JobLocks = Default::default();
    // Harvest watcher (§10.1): drain the hook-enqueued queue every minute.
    {
        let state = Arc::clone(&state);
        let runner = state.config.maintenance.runner.clone();
        let locks = Arc::clone(&brain_locks);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                process_harvest_locked(&state, &runner, &locks).await;
            }
        });
    }
    for (name, job) in state.config.maintenance.jobs.clone() {
        let Some(period) = cadence_duration(&job.cadence) else {
            tracing::warn!(job = %name, cadence = %job.cadence, "unparseable cadence; skipping");
            continue;
        };
        let state = Arc::clone(&state);
        let locks = Arc::clone(&brain_locks);
        let runner = state.config.maintenance.runner.clone();
        tokio::spawn(async move {
            // Jitter to avoid thundering herds (§12.2): per-job (hash of the
            // job name), spread over up to a minute — pid-derived jitter was
            // identical for every job in the process.
            let jitter = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                name.hash(&mut h);
                Duration::from_millis(h.finish() % 60_000)
            };
            tokio::time::sleep(jitter).await;
            let mut tick = tokio::time::interval(period);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                // §1d: skip unless the cadence has actually elapsed. Guards the
                // immediate first tick and re-fire-on-restart (interval has no
                // memory across daemon restarts).
                if !job_is_due(&state, &name, period) {
                    continue;
                }
                let targets = resolve_targets(&state, &job.brains).await;
                for brain in targets {
                    // One job per brain at a time.
                    let _guard = job_lock(&locks, &brain).await;
                    // §3 two-brain grant: target + maintenance-audit (when present).
                    let grant = audit_grant(&state, &brain).await;
                    let mut prompt = format!(
                        "{}\n\nTarget brain: {brain}.",
                        job_prompt(&state, &name).await
                    );
                    if grant.iter().any(|b| b == AUDIT_BRAIN) {
                        prompt.push_str(&audit_directive(&name, &brain));
                    }
                    let timeout = Duration::from_secs(600);
                    // Scoped token (§7.3): this run writes only the granted brains.
                    let token = state
                        .mint_job_token(&name, grant, timeout + Duration::from_secs(300))
                        .await;
                    match run_scoped_job(&state, &runner, &prompt, timeout, &token).await {
                        Ok((ok, out)) => {
                            write_report(&state, &brain, &name, ok, &out);
                        }
                        Err(e) => tracing::warn!(job = %name, %brain, "runner failed: {e}"),
                    }
                }
                // §1d: mark the pass done so the next tick / a restart won't
                // re-fire until the cadence elapses again.
                record_job_run(&state, &name);
            }
        });
    }
}

/// §12.4: per-run markdown report under the brain's reports/ dir.
fn write_report(state: &Arc<AppState>, brain: &str, job: &str, ok: bool, output: &str) {
    let dir = state.home.join("brains").join(brain).join("reports");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(%brain, %job, dir = %dir.display(), "creating reports dir: {e}");
    }
    let path = dir.join(format!(
        "{}-{job}.md",
        chrono::Utc::now().format("%Y-%m-%dT%H-%M-%SZ")
    ));
    let body = format!(
        "# {job} on {brain}\n\n- outcome: {}\n- at: {}\n\n## Runner output\n\n```\n{output}\n```\n",
        if ok { "ok" } else { "failed" },
        chrono::Utc::now().to_rfc3339(),
    );
    if let Err(e) = std::fs::write(&path, body) {
        tracing::warn!(%brain, %job, path = %path.display(), "writing job report: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadences_parse() {
        assert_eq!(cadence_duration("hourly"), Some(Duration::from_secs(3600)));
        assert_eq!(
            cadence_duration("nightly"),
            Some(Duration::from_secs(86_400))
        );
        assert_eq!(
            cadence_duration("weekly"),
            Some(Duration::from_secs(604_800))
        );
        assert_eq!(cadence_duration("5s"), Some(Duration::from_secs(5)));
        assert_eq!(cadence_duration("sometimes"), None);
    }

    #[tokio::test]
    async fn runner_substitutes_whole_elements_and_times_out() {
        // Exec-style argv: "{prompt}" as its own element is substituted.
        let (ok, out) = run_job(
            &["echo".into(), "ran:".into(), "{prompt}".into()],
            "the-prompt",
            Duration::from_secs(5),
            &[],
        )
        .await
        .unwrap();
        assert!(ok);
        assert_eq!(out, "ran: the-prompt");

        // {prompt} embedded inside a larger element would splice prompt text
        // into a shell command line — refused, never spawned.
        let (ok, out) = run_job(
            &["sh".into(), "-c".into(), "echo ran: {prompt}".into()],
            "the-prompt",
            Duration::from_secs(5),
            &[],
        )
        .await
        .unwrap();
        assert!(!ok);
        assert!(
            out.contains("whole argv element"),
            "embedded {{prompt}} must be refused as a config error, got: {out}"
        );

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

    #[test]
    fn job_mcp_config_carries_the_scoped_token_and_local_url() {
        let f = write_job_mcp_config(27246, "bj_scopedtoken").unwrap();
        let raw = std::fs::read_to_string(f.path()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let brains = &v["mcpServers"]["brains"];
        assert_eq!(brains["type"], "http");
        assert_eq!(brains["url"], "http://127.0.0.1:27246/mcp");
        assert_eq!(brains["headers"]["Authorization"], "Bearer bj_scopedtoken");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(f.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "token config must be 0600");
        }
    }
}
