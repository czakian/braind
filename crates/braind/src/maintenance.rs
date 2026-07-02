//! Lifecycle mechanics (§12): the server half of every job — candidates
//! are cheap queries, apply is validated batch mutation with `actor.job`
//! set. Judgment lives in the runner agents (their prompts are the
//! skills/jobs/ corpus). Plus `import_corpus` (§12.5): bulk seed-tier
//! ingestion, which is also how the toolbox and personas regions load.

use std::path::Path;
use std::sync::Arc;

use brain_core::error::{BrainError, Result};
use brain_core::journal::{Actor, Op};
use brain_core::record::{Evidence, EvidenceType, Kind, Origin, Record, RecordId, Tier};
use brain_core::store::Snapshot;
use chrono::{Duration, Utc};
use serde_json::{json, Value};

use crate::state::AppState;

fn job_actor(job: &str) -> Actor {
    Actor {
        host: std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()),
        session: None,
        agent: "maintenance".into(),
        job: Some(job.to_string()),
    }
}

/// `maintenance { brain, op: candidates|apply, task, payload }` (§9).
pub async fn maintenance(state: &Arc<AppState>, args: &Value) -> Result<Value> {
    let brain_name = args
        .get("brain")
        .and_then(Value::as_str)
        .ok_or_else(|| BrainError::InvalidConfig("brain required".into()))?;
    let task = args
        .get("task")
        .and_then(Value::as_str)
        .ok_or_else(|| BrainError::InvalidConfig("task required".into()))?;
    let op = args.get("op").and_then(Value::as_str).unwrap_or("candidates");
    match op {
        "candidates" => candidates(state, brain_name, task).await,
        "apply" => apply(state, brain_name, task, args.get("payload").cloned().unwrap_or(json!({}))).await,
        other => Err(BrainError::InvalidConfig(format!("unknown op {other:?}"))),
    }
}

async fn candidates(state: &Arc<AppState>, brain_name: &str, task: &str) -> Result<Value> {
    let brain = state.registry.get(brain_name).await?;
    let snap = brain.snapshot().await?;
    let all = snap.scan().await?;
    let now = Utc::now();
    let live: Vec<&Record> = all.iter().filter(|r| !r.tombstone && r.superseded_by.is_none()).collect();

    let brief = |r: &Record| {
        json!({
            "id": r.id.to_string(), "title": r.title, "kind": format!("{:?}", r.kind).to_lowercase(),
            "tier": format!("{:?}", r.tier).to_lowercase(),
            "confidence": r.confidence, "effective_confidence": r.effective_confidence(now),
            "utility": r.utility, "access_count": r.access_count,
            "age_days": (now - r.created_at).num_days(),
            "last_verified_days": r.last_verified_at.map(|v| (now - v).num_days()),
            "needs_evidence": r.needs_evidence,
        })
    };

    let out = match task {
        // §12.3 prune: learned tier only, auto-prunable kinds, scored low.
        "prune" => {
            let load_bearing: Vec<RecordId> = live
                .iter()
                .flat_map(|r| r.links.iter().map(|l| l.to.record))
                .collect();
            let c: Vec<Value> = live
                .iter()
                .filter(|r| {
                    r.tier.prunable()
                        && r.kind.semantics().auto_prunable
                        && !load_bearing.contains(&r.id)
                        && (now - r.created_at) > Duration::days(30)
                        && r.utility < 0.1
                        && r.access_count < 2
                })
                .map(|r| brief(r))
                .collect();
            json!({"task": "prune", "candidates": c,
                   "note": "seed tier and link targets excluded server-side (§12.7, §3.3)"})
        }
        // §12.3 dedupe: v0 clusters by normalized title (cosine clusters
        // arrive with persistent vectors).
        "dedupe" => {
            let mut clusters: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
            for r in &live {
                let key: String = r.title.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
                clusters.entry(key).or_default().push(brief(r));
            }
            let c: Vec<Value> = clusters.into_values().filter(|v| v.len() > 1).map(Value::Array).collect();
            json!({"task": "dedupe", "clusters": c})
        }
        // §12.3 re-ground: verification age over policy, by access.
        "reground" => {
            let mut c: Vec<&Record> = live
                .iter()
                .filter(|r| {
                    let anchor = r.last_verified_at.unwrap_or(r.created_at);
                    (now - anchor) > Duration::days(7) || r.last_verified_at.is_none()
                })
                .copied()
                .collect();
            c.sort_by_key(|r| std::cmp::Reverse(r.access_count));
            let c: Vec<Value> = c.iter().map(|r| {
                let mut b = brief(r);
                b["evidence"] = serde_json::to_value(&r.evidence).unwrap_or(Value::Null);
                b
            }).collect();
            json!({"task": "reground", "candidates": c,
                   "note": "command evidence runs inside the sandbox; provenance gate applies (§13.2)"})
        }
        // §12.3 synthesize: episode clusters by shared topic, low recent access.
        "synthesize" => {
            let mut by_topic: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
            for r in live.iter().filter(|r| r.kind == Kind::Episode) {
                for t in &r.topics {
                    by_topic.entry(t.clone()).or_default().push(brief(r));
                }
            }
            let c: Vec<Value> = by_topic
                .into_iter()
                .filter(|(_, v)| v.len() >= 3)
                .map(|(topic, members)| json!({"topic": topic, "members": members}))
                .collect();
            json!({"task": "synthesize", "clusters": c})
        }
        // §12.7 promote: high-utility learned records vs global regions.
        "promote" => {
            let mut c = Vec::new();
            for r in live.iter().filter(|r| r.tier == Tier::Learned && r.utility >= 0.3) {
                let mut targets = Vec::new();
                for global in state.registry.list().await {
                    if global == brain_name {
                        continue;
                    }
                    let g = state.registry.get(&global).await?;
                    if !matches!(g.config.scope, brain_core::config::BrainScope::Global) {
                        continue;
                    }
                    let gsnap = g.snapshot().await?;
                    let topics: Vec<String> = gsnap.scan().await?.iter().flat_map(|x| x.topics.clone()).collect();
                    if r.topics.iter().any(|t| topics.iter().any(|gt| gt == t || gt.starts_with(t.as_str()))) {
                        targets.push(global);
                    }
                }
                if !targets.is_empty() {
                    let mut b = brief(r);
                    b["targets"] = json!(targets);
                    c.push(b);
                }
            }
            json!({"task": "promote", "candidates": c,
                   "rubric": ["generalizes beyond this repository", "evidence reproducible outside it",
                              "not already covered in the target (think first)", "recently verified or confidence >= 0.7"]})
        }
        // §12.6 dream / §12.3 observe/deepen: the day's assembled materials.
        "dream" | "observe" | "deepen" => {
            let recent: Vec<Value> = all
                .iter()
                .filter(|r| (now - r.updated_at) < Duration::days(1))
                .map(brief)
                .collect();
            let transcripts: Vec<String> = state
                .config
                .maintenance
                .jobs
                .get("dream")
                .and_then(|j| j.extra.get("transcripts"))
                .and_then(|t| t.clone().try_into::<Vec<String>>().ok())
                .unwrap_or_default();
            json!({"task": task, "day_records": recent, "transcript_paths": transcripts,
                   "note": "diff what happened against what was harvested (§12.6)"})
        }
        other => return Err(BrainError::InvalidConfig(format!("unknown task {other:?}"))),
    };
    Ok(out)
}

/// Validated batch mutations, journaled with actor.job (§12.1).
async fn apply(state: &Arc<AppState>, brain_name: &str, task: &str, payload: Value) -> Result<Value> {
    let brain = state.registry.get(brain_name).await?;
    let now = Utc::now();
    let actor = job_actor(task);
    let ids = |key: &str| -> Vec<RecordId> {
        payload
            .get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str()?.parse().ok()).collect())
            .unwrap_or_default()
    };
    let reason = payload.get("reason").and_then(Value::as_str).map(str::to_string);

    match task {
        // prune/dedupe losers/synthesize originals → tombstone batch.
        "prune" | "dedupe" | "synthesize" => {
            let mut batch = Vec::new();
            for id in ids("tombstone") {
                if let Some(mut r) = brain.get(id).await? {
                    // The server re-checks the §12.7 guarantee even if the
                    // agent got it wrong: seed tier never tombstoned by jobs.
                    if !r.tier.prunable() {
                        continue;
                    }
                    r.tombstone = true;
                    r.updated_at = now;
                    batch.push(r);
                }
            }
            let n = batch.len();
            if !batch.is_empty() {
                brain.apply_batch(Op::Compact, actor, reason, batch, now).await?;
            }
            Ok(json!({"tombstoned": n}))
        }
        // re-ground verdicts: verified ids get fresh verification + restored
        // confidence; failed ids decay.
        "reground" => {
            let mut batch = Vec::new();
            for id in ids("verified") {
                if let Some(mut r) = brain.get(id).await? {
                    r.last_verified_at = Some(now);
                    if let Some(c) = payload.get("restore_confidence").and_then(Value::as_f64) {
                        r.confidence = c as f32;
                    }
                    r.updated_at = now;
                    batch.push(r);
                }
            }
            for id in ids("failed") {
                if let Some(mut r) = brain.get(id).await? {
                    r.confidence = (r.confidence * 0.5).max(0.05);
                    r.updated_at = now;
                    batch.push(r);
                }
            }
            let n = batch.len();
            if !batch.is_empty() {
                brain.apply_batch(Op::Relearn, actor, reason, batch, now).await?;
            }
            Ok(json!({"updated": n}))
        }
        other => Err(BrainError::InvalidConfig(format!(
            "apply for {other:?} goes through learn/relearn with the job's session"
        ))),
    }
}

/// `import_corpus` (§12.5): bulk-ingest markdown sources at tier seed.
/// Files with YAML frontmatter (title/kind/topics) import as their declared
/// kind — this is how skills/ and personas/ seed the toolbox (§10, §10.2);
/// everything else lands as kind source.
pub async fn import_corpus(state: &Arc<AppState>, args: &Value) -> Result<Value> {
    let brain_name = args
        .get("brain")
        .and_then(Value::as_str)
        .ok_or_else(|| BrainError::InvalidConfig("brain required".into()))?;
    let brain = state.registry.get(brain_name).await?;
    let sources: Vec<String> = args
        .get("sources")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if sources.is_empty() {
        return Err(BrainError::InvalidConfig("sources required".into()));
    }

    let mut files = Vec::new();
    for src in &sources {
        collect_markdown(Path::new(src), &mut files)?;
    }

    let snap = brain.snapshot().await?;
    let existing_titles: Vec<String> = snap.scan().await?.iter().filter(|r| !r.tombstone).map(|r| r.title.clone()).collect();

    let mut batch = Vec::new();
    let mut skipped = 0usize;
    for path in &files {
        let content = std::fs::read_to_string(path)?;
        let (meta, body) = split_frontmatter(&content);
        let title = meta
            .get("title")
            .cloned()
            .unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().to_string());
        if existing_titles.contains(&title) {
            skipped += 1; // idempotent re-import
            continue;
        }
        let kind = match meta.get("kind").map(String::as_str) {
            Some("skill") => Kind::Skill,
            Some("persona") => Kind::Persona,
            Some("procedure") => Kind::Procedure,
            _ => Kind::Source,
        };
        let mut r = Record::new(
            brain_name,
            kind,
            title,
            body.to_string(),
            vec![Evidence {
                etype: EvidenceType::File,
                reference: path.display().to_string(),
                note: Some("corpus source".into()),
                expect: None,
            }],
            0.7,
            Origin {
                host: std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()),
                agent: "import_corpus".into(),
                session: None,
                job: Some("seed:corpus".into()),
            },
            Utc::now(),
        );
        r.tier = Tier::Seed;
        if let Some(topics) = meta.get("topics") {
            r.topics = topics
                .trim_matches(['[', ']'])
                .split(',')
                .map(|t| t.trim().trim_matches(['"', '\'']).to_string())
                .filter(|t| !t.is_empty())
                .collect();
        }
        batch.push(r);
    }

    let imported = batch.len();
    if !batch.is_empty() {
        brain
            .apply_batch(Op::Import, job_actor("seed:corpus"), Some("import_corpus".into()), batch, Utc::now())
            .await?;
    }
    Ok(json!({"imported": imported, "skipped": skipped, "files": files.len(), "tier": "seed"}))
}

fn collect_markdown(path: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    if path.is_file() {
        if path.extension().is_some_and(|e| e == "md") {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    if path.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(path)?.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for e in entries {
            collect_markdown(&e, out)?;
        }
    }
    Ok(())
}

/// Minimal YAML frontmatter: `key: value` lines between `---` fences.
fn split_frontmatter(content: &str) -> (std::collections::BTreeMap<String, String>, &str) {
    let mut meta = std::collections::BTreeMap::new();
    let Some(rest) = content.strip_prefix("---\n") else {
        return (meta, content);
    };
    let Some(end) = rest.find("\n---") else {
        return (meta, content);
    };
    for line in rest[..end].lines() {
        if let Some((k, v)) = line.split_once(':') {
            meta.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let body = rest[end + 4..].trim_start_matches('\n');
    (meta, body)
}
