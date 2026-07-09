//! Lifecycle mechanics (§12): the server half of every job — candidates
//! are cheap queries, apply is validated batch mutation with `actor.job`
//! set. Judgment lives in the runner agents (their prompts are the
//! skills/jobs/ corpus). Plus `import_corpus` (§12.5): bulk seed-tier
//! ingestion, which is also how the toolbox and personas regions load.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use brain_core::brain::Brain;
use brain_core::config::BrainManifest;
use brain_core::error::{BrainError, Result};
use brain_core::journal::{Actor, Op};
use brain_core::record::{
    Evidence, EvidenceType, Kind, Link, LinkRel, Origin, Record, RecordId, RecordRef, Tier,
};
use brain_core::store::Snapshot;
use brain_core::taxonomy::{Taxonomy, Term};
use brain_embed::Embedder;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

use crate::state::AppState;

/// Embedder outputs are L2-normalized (§5.1), so dot = cosine.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn job_actor(state: &AppState, job: &str) -> Actor {
    Actor {
        host: state.hostname.clone(),
        session: None,
        agent: "maintenance".into(),
        job: Some(job.to_string()),
    }
}

/// Bridges a `spawn_blocking` join failure (task panic) into `BrainError`'s
/// existing `Io` variant — the blocking task in `import_corpus` only ever
/// does fallible fs I/O, so a dedicated error variant isn't warranted for
/// this rare path.
fn join_err(e: tokio::task::JoinError) -> BrainError {
    BrainError::Io(std::io::Error::other(format!(
        "spawn_blocking panicked: {e}"
    )))
}

/// Owned output of the sync fs segment of `import_corpus` (batch, pending
/// links, skipped count, file count) — named to keep the `spawn_blocking`
/// signature clippy-clean (`type_complexity`).
type CorpusScanResult = (Vec<Record>, Vec<(usize, LinkRel, String)>, usize, usize);

// ── Region manifest helpers (§5.5) ──────────────────────────────────────────

/// Refresh the per-brain region manifest (§5.5 region manifests/leads).
/// Centroid = mean of dense embeddings of "title + body-first-line" per live
/// record (None only when the brain has no live records). Writes atomically
/// to `<brain_dir>/manifest.json`.
pub async fn refresh_manifest(brain: &Brain, embedder: &dyn Embedder) -> Result<BrainManifest> {
    let snap = brain.snapshot().await?;
    let all = snap.scan().await?;
    let live: Vec<&Record> = all
        .iter()
        .filter(|r| !r.tombstone && r.superseded_by.is_none())
        .collect();

    let mut topic_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
    for r in &live {
        for t in &r.topics {
            *topic_counts.entry(t.clone()).or_default() += 1;
        }
        for t in &r.tags {
            *tag_counts.entry(t.clone()).or_default() += 1;
        }
    }
    let top10 = |counts: BTreeMap<String, usize>| -> Vec<(String, usize)> {
        let mut v: Vec<_> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(10);
        v
    };

    let (centroid, encoder) = {
        let texts: Vec<String> = live
            .iter()
            .map(|r| format!("{} {}", r.title, r.body.split('\n').next().unwrap_or("")))
            .collect();
        if texts.is_empty() {
            (None, None)
        } else {
            match embedder.embed_docs(&texts).await {
                Ok(vecs) if !vecs.is_empty() => {
                    let dim = vecs[0].len();
                    let n = vecs.len() as f32;
                    let mut acc = vec![0.0f32; dim];
                    for v in &vecs {
                        for (a, x) in acc.iter_mut().zip(v) {
                            *a += x;
                        }
                    }
                    for x in &mut acc {
                        *x /= n;
                    }
                    (Some(acc), Some(embedder.id().clone()))
                }
                _ => (None, None),
            }
        }
    };

    let manifest = BrainManifest {
        record_count: live.len(),
        tombstones: all.iter().filter(|r| r.tombstone).count(),
        top_topics: top10(topic_counts),
        top_tags: top10(tag_counts),
        centroid,
        encoder,
        refreshed_at: Utc::now(),
    };

    // Atomic write: temp file + rename (same pattern as FileStore, §6).
    let tmp = brain.dir.join("manifest.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&tmp, brain.dir.join("manifest.json"))?;

    Ok(manifest)
}

// ── Taxonomy helpers (§3.3) ─────────────────────────────────────────────────

fn load_taxonomy(home: &Path) -> Result<Taxonomy> {
    let path = home.join("taxonomy.toml");
    match std::fs::read_to_string(&path) {
        Ok(s) => Taxonomy::from_toml(&s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Taxonomy::default()),
        Err(e) => Err(e.into()),
    }
}

fn save_taxonomy(home: &Path, taxonomy: &Taxonomy) -> Result<()> {
    let tmp = home.join("taxonomy.toml.tmp");
    std::fs::write(&tmp, taxonomy.to_toml()?)?;
    std::fs::rename(&tmp, home.join("taxonomy.toml"))?;
    Ok(())
}

// ── MCP entry point ─────────────────────────────────────────────────────────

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
    let op = args
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("candidates");
    match op {
        "candidates" => candidates(state, brain_name, task).await,
        "apply" => {
            apply(
                state,
                brain_name,
                task,
                args.get("payload").cloned().unwrap_or(json!({})),
            )
            .await
        }
        other => Err(BrainError::InvalidConfig(format!("unknown op {other:?}"))),
    }
}

async fn candidates(state: &Arc<AppState>, brain_name: &str, task: &str) -> Result<Value> {
    let brain = state.registry.get(brain_name).await?;
    let snap = brain.snapshot().await?;
    let all = snap.scan().await?;
    let now = Utc::now();
    let live: Vec<&Record> = all
        .iter()
        .filter(|r| !r.tombstone && r.superseded_by.is_none())
        .collect();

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
        // §12.3 dedupe: cosine ≥0.92 greedy clusters over record vectors.
        "dedupe" => {
            let texts: Vec<String> = live
                .iter()
                .map(|r| format!("{} {}", r.title, r.body.lines().next().unwrap_or("")))
                .collect();
            let mut vecs: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
            for batch in texts.chunks(64) {
                vecs.extend(
                    state
                        .embedder
                        .embed_docs(batch)
                        .await
                        .map_err(|e| BrainError::InvalidConfig(format!("dedupe embed: {e}")))?,
                );
            }
            // Greedy: join the first cluster whose seed is ≥0.92.
            let mut clusters: Vec<(usize, Vec<usize>)> = Vec::new();
            for i in 0..vecs.len() {
                match clusters
                    .iter_mut()
                    .find(|(seed, _)| dot(&vecs[*seed], &vecs[i]) >= 0.92)
                {
                    Some((_, members)) => members.push(i),
                    None => clusters.push((i, vec![i])),
                }
            }
            let c: Vec<Value> = clusters
                .into_iter()
                .filter(|(_, m)| m.len() > 1)
                .map(|(_, m)| Value::Array(m.iter().map(|i| brief(live[*i])).collect()))
                .collect();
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
            let c: Vec<Value> = c
                .iter()
                .map(|r| {
                    let mut b = brief(r);
                    b["evidence"] = serde_json::to_value(&r.evidence).unwrap_or(Value::Null);
                    // §13.2 provenance gate, made explicit for runner prompts:
                    // command evidence splits by the server-maintained
                    // `interactive_ok` blessing. Blessed commands may re-run
                    // unattended in the sandbox; unblessed ones verify passively
                    // until a human blesses them. Files/URLs verify passively
                    // as before and are listed in neither bucket.
                    let (blessed, unblessed): (Vec<&Evidence>, Vec<&Evidence>) = r
                        .evidence
                        .iter()
                        .filter(|e| e.etype == EvidenceType::Command)
                        .partition(|e| e.interactive_ok);
                    b["sandbox_eligible"] = json!(blessed
                        .iter()
                        .map(|e| e.reference.clone())
                        .collect::<Vec<_>>());
                    b["passive_only"] = json!(unblessed
                        .iter()
                        .map(|e| e.reference.clone())
                        .collect::<Vec<_>>());
                    b
                })
                .collect();
            json!({"task": "reground", "candidates": c,
                   "note": "command evidence runs inside the sandbox; provenance gate applies (§13.2). \
                            sandbox_eligible/passive_only list command-evidence refs by interactive_ok."})
        }
        // §12.3 synthesize: episode clusters by shared topic, low recent access.
        // manifest_refresh hint tells the runner that apply will refresh
        // the region manifest after tombstoning (§5.5).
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
            json!({"task": "synthesize", "clusters": c, "manifest_refresh": true})
        }
        // §3.3 taxonomy graduation: tags on ≥3 live records not yet in the
        // host taxonomy are graduation candidates (dream-defrag work, §12.6).
        // Hosted as a distinct task so it can run standalone or compose into
        // the dream cycle — cleaner than burdening the dream arm with a
        // different apply contract.
        "taxonomy" => {
            let taxonomy = load_taxonomy(&state.home)?;
            let mut tag_counts: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for r in &live {
                for t in &r.tags {
                    tag_counts
                        .entry(t.clone())
                        .or_default()
                        .push(r.title.clone());
                }
            }
            let candidates: Vec<Value> = tag_counts
                .into_iter()
                .filter(|(tag, titles)| titles.len() >= 3 && !taxonomy.terms.contains_key(tag))
                .map(|(tag, titles)| {
                    let count = titles.len();
                    let sample: Vec<&String> = titles.iter().take(3).collect();
                    json!({"tag": tag, "count": count, "sample_titles": sample})
                })
                .collect();
            json!({"task": "taxonomy", "graduation_candidates": candidates,
                   "note": "propose {\"graduate\":[{\"tag\":\"...\",\"topic\":\"...\"}]} in apply payload (§3.3)"})
        }
        // §12.7 promote: high-utility learned records vs global regions.
        "promote" => {
            // Global-brain topic sets are built once up front — inside the
            // candidate loop this was O(candidates × brains × records) with
            // a full snapshot clone per pair.
            let mut global_topics: Vec<(String, BTreeSet<String>)> = Vec::new();
            for global in state.registry.list().await {
                if global == brain_name {
                    continue;
                }
                let g = state.registry.get(&global).await?;
                if !matches!(g.config.scope, brain_core::config::BrainScope::Global) {
                    continue;
                }
                let gsnap = g.snapshot().await?;
                let topics: BTreeSet<String> = gsnap
                    .records()
                    .values()
                    .flat_map(|x| x.topics.iter().cloned())
                    .collect();
                global_topics.push((global, topics));
            }
            let mut c = Vec::new();
            for r in live
                .iter()
                .filter(|r| r.tier == Tier::Learned && r.utility >= 0.3)
            {
                let targets: Vec<&String> = global_topics
                    .iter()
                    .filter(|(_, topics)| {
                        r.topics.iter().any(|t| {
                            topics
                                .iter()
                                .any(|gt| gt == t || gt.starts_with(t.as_str()))
                        })
                    })
                    .map(|(name, _)| name)
                    .collect();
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
async fn apply(
    state: &Arc<AppState>,
    brain_name: &str,
    task: &str,
    payload: Value,
) -> Result<Value> {
    let brain = state.registry.get(brain_name).await?;
    let now = Utc::now();
    let actor = job_actor(state, task);
    // Batch entries arrive as bare id strings, `brain:ulid` refs, or
    // `{id, reason}` objects — the checked-in job prompts use the latter.
    let ids = |key: &str| -> Vec<RecordId> {
        payload
            .get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| {
                        let raw = v.as_str().or_else(|| v.get("id").and_then(Value::as_str))?;
                        raw.rsplit(':').next()?.parse().ok()
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string);

    match task {
        // prune/dedupe losers → tombstone batch (§12.3).
        "prune" | "dedupe" => {
            let (tombstoned, rejected) = tombstone_batch(
                state,
                &brain,
                brain_name,
                ids("tombstone"),
                actor,
                reason,
                now,
            )
            .await?;
            Ok(json!({"tombstoned": tombstoned, "rejected": rejected}))
        }
        // synthesize originals → tombstone batch + manifest refresh (§5.5):
        // the region manifest is refreshed after compaction so suggest_brains
        // centroid ranking reflects the post-synthesize vocabulary (§8.5).
        "synthesize" => {
            let (tombstoned, rejected) = tombstone_batch(
                state,
                &brain,
                brain_name,
                ids("tombstone"),
                actor,
                reason,
                now,
            )
            .await?;
            if let Err(e) = refresh_manifest(&brain, &*state.embedder).await {
                tracing::warn!(brain = %brain_name, "manifest refresh after synthesize: {e}");
            }
            Ok(json!({"tombstoned": tombstoned, "rejected": rejected, "manifest_refreshed": true}))
        }
        // Direct manifest refresh (§5.5): a standalone op so the scheduler's
        // synthesize job prompt can reference it and the seeding protocol can
        // call it immediately after seeding (§12.5 step 4).
        "manifest" => {
            let m = refresh_manifest(&brain, &*state.embedder).await?;
            Ok(
                json!({"manifest_refreshed": true, "record_count": m.record_count,
                      "has_centroid": m.centroid.is_some()}),
            )
        }
        // §3.3 taxonomy graduation: rewrite tag → topic on affected records
        // and persist the updated taxonomy to ~/.braind/taxonomy.toml.
        // Follows Taxonomy::merge (term-by-term union, local wins on conflict).
        "taxonomy" => {
            let graduates = payload
                .get("graduate")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if graduates.is_empty() {
                return Ok(json!({"graduated": 0, "records_retagged": 0}));
            }
            // ~/.braind/taxonomy.toml is host-global read-modify-write state;
            // taxonomy_lock serializes the whole load→merge→save span. The
            // brain lock is taken second (only this site holds both).
            let _tax = state.taxonomy_lock.lock().await;
            let _guard = state.lock_brain(brain_name).await;
            let mut taxonomy = load_taxonomy(&state.home)?;
            let snap = brain.snapshot().await?;
            let all = snap.scan().await?;
            // Keyed by record id so multiple graduating tags apply to the
            // same record without creating duplicate batch entries.
            let mut record_updates: BTreeMap<RecordId, Record> = BTreeMap::new();
            let mut graduated = 0usize;
            for entry in &graduates {
                let Some(tag) = entry.get("tag").and_then(Value::as_str) else {
                    continue;
                };
                let Some(topic) = entry.get("topic").and_then(Value::as_str) else {
                    continue;
                };
                brain_core::taxonomy::validate_path(topic)?;
                let mut patch = Taxonomy::default();
                patch.insert(
                    topic.to_string(),
                    Term {
                        description: None,
                        aliases: vec![tag.to_string()],
                    },
                )?;
                taxonomy.merge(&patch);
                graduated += 1;
                for r in &all {
                    if r.tombstone || r.superseded_by.is_some() {
                        continue;
                    }
                    if !r.tags.contains(&tag.to_string()) {
                        continue;
                    }
                    let upd = record_updates.entry(r.id).or_insert_with(|| r.clone());
                    upd.tags.retain(|t| t != tag);
                    if !upd.topics.contains(&topic.to_string()) {
                        upd.topics.push(topic.to_string());
                    }
                    upd.updated_at = now;
                }
            }
            let retagged = record_updates.len();
            let batch: Vec<Record> = record_updates.into_values().collect();
            if !batch.is_empty() {
                brain
                    .apply_batch(Op::Relearn, actor, reason, batch, now)
                    .await?;
            }
            // Persist only after the record batch commits — a failed batch
            // must not leave the taxonomy with terms no record carries.
            save_taxonomy(&state.home, &taxonomy)?;
            Ok(json!({"graduated": graduated, "records_retagged": retagged}))
        }
        // re-ground verdicts: verified ids get fresh verification + restored
        // confidence; failed ids decay.
        "reground" => {
            let _guard = state.lock_brain(brain_name).await;
            let mut batch = Vec::new();
            for id in ids("verified") {
                if let Some(mut r) = brain.get(id).await? {
                    r.last_verified_at = Some(now);
                    if let Some(c) = payload.get("restore_confidence").and_then(Value::as_f64) {
                        // Scoped job tokens reach this arm; clamp the
                        // runner-supplied value into confidence range.
                        r.confidence = (c as f32).clamp(0.0, 1.0);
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
                brain
                    .apply_batch(Op::Relearn, actor, reason, batch, now)
                    .await?;
            }
            Ok(json!({"updated": n}))
        }
        other => Err(BrainError::InvalidConfig(format!(
            "apply for {other:?} goes through learn/relearn with the job's session"
        ))),
    }
}

/// Shared apply body for prune/dedupe/synthesize: validated tombstone batch.
/// Runner-supplied ids are untrusted, so the server re-checks what the
/// candidates note promised (§12.7, §3.3): seed tier is never job-tombstoned,
/// and link targets are load-bearing — the target set is re-derived from the
/// brain's live records here, not trusted from the candidates pass. Holds the
/// per-brain mutation lock across the whole find→mutate→apply span.
async fn tombstone_batch(
    state: &Arc<AppState>,
    brain: &Brain,
    brain_name: &str,
    ids: Vec<RecordId>,
    actor: Actor,
    reason: Option<String>,
    now: DateTime<Utc>,
) -> Result<(usize, usize)> {
    let _guard = state.lock_brain(brain_name).await;
    let snap = brain.snapshot().await?;
    let load_bearing: BTreeSet<RecordId> = snap
        .records()
        .values()
        .filter(|r| !r.tombstone && r.superseded_by.is_none())
        .flat_map(|r| r.links.iter().map(|l| l.to.record))
        .collect();
    let mut batch = Vec::new();
    let mut rejected = 0usize;
    for id in ids {
        if let Some(mut r) = brain.get(id).await? {
            if !r.tier.prunable() || load_bearing.contains(&id) {
                rejected += 1;
                continue;
            }
            r.tombstone = true;
            r.updated_at = now;
            batch.push(r);
        }
    }
    let tombstoned = batch.len();
    if !batch.is_empty() {
        brain
            .apply_batch(Op::Compact, actor, reason, batch, now)
            .await?;
    }
    Ok((tombstoned, rejected))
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
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if sources.is_empty() {
        return Err(BrainError::InvalidConfig("sources required".into()));
    }

    let snap = brain.snapshot().await?;
    let existing: BTreeMap<String, RecordId> = snap
        .scan()
        .await?
        .iter()
        .filter(|r| !r.tombstone)
        .map(|r| (r.title.clone(), r.id))
        .collect();

    // Directory walk, per-file read, frontmatter parse, and Record/pending-
    // link construction are sync fs work with zero `.await` inside — one
    // blocking closure over owned data. `existing` is cloned in (read-only
    // title-dedup check); the original stays available for link resolution
    // below.
    let brain_name_owned = brain_name.to_string();
    let hostname = state.hostname.clone();
    let existing_for_dedup = existing.clone();
    let (mut batch, pending_links, skipped, file_count): CorpusScanResult =
        tokio::task::spawn_blocking(move || -> Result<CorpusScanResult> {
            let mut files = Vec::new();
            for src in &sources {
                collect_markdown(Path::new(src), &mut files)?;
            }

            let mut batch = Vec::new();
            let mut skipped = 0usize;
            // Frontmatter link declarations, resolved after the whole batch
            // exists: (batch index, rel, "brain:Title" | "Title") — see
            // resolution below.
            let mut pending_links: Vec<(usize, LinkRel, String)> = Vec::new();
            for path in &files {
                let content = std::fs::read_to_string(path)?;
                let (meta, body) = split_frontmatter(&content);
                let title = meta.get("title").cloned().unwrap_or_else(|| {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string()
                });
                if existing_for_dedup.contains_key(&title) {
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
                    &brain_name_owned,
                    kind,
                    title,
                    body.to_string(),
                    vec![Evidence {
                        etype: EvidenceType::File,
                        reference: path.display().to_string(),
                        note: Some("corpus source".into()),
                        expect: None,
                        interactive_ok: false,
                    }],
                    0.7,
                    Origin {
                        host: hostname.clone(),
                        agent: "import_corpus".into(),
                        session: None,
                        job: Some("seed:corpus".into()),
                    },
                    Utc::now(),
                );
                r.tier = Tier::Seed;
                // Seed corpus is exempt from the evidence-contract flag
                // (§12.7): a skill playbook has no command to cite, so
                // Record::new's default-tier flag would mark the system's own
                // playbooks needs_evidence forever.
                r.refresh_needs_evidence();
                if let Some(topics) = meta.get("topics") {
                    r.topics = topics
                        .trim_matches(['[', ']'])
                        .split(',')
                        .map(|t| t.trim().trim_matches(['"', '\'']).to_string())
                        .filter(|t| !t.is_empty())
                        .collect();
                }
                // Rel-named frontmatter keys declare §3.3 edges by title
                // (ULIDs don't exist at authoring time):
                // `requires: ["toolbox:Think — …"]`.
                for (key, rel) in [
                    ("requires", LinkRel::Requires),
                    ("produces", LinkRel::Produces),
                    ("part_of", LinkRel::PartOf),
                    ("see_also", LinkRel::SeeAlso),
                    ("contradicts", LinkRel::Contradicts),
                ] {
                    if let Some(raw) = meta.get(key) {
                        for target in raw
                            .trim_matches(['[', ']'])
                            .split(',')
                            .map(|t| t.trim().trim_matches(['"', '\'']).to_string())
                            .filter(|t| !t.is_empty())
                        {
                            pending_links.push((batch.len(), rel, target));
                        }
                    }
                }
                batch.push(r);
            }
            let file_count = files.len();
            Ok((batch, pending_links, skipped, file_count))
        })
        .await
        .map_err(join_err)??;

    // Resolve declared links: a `brain:` prefix naming a registered brain
    // scopes the title lookup there; otherwise the whole string is a title
    // in this brain (batch first, then already-imported records). Unresolved
    // targets are reported, never silently dropped (§12.5).
    let batch_ids: BTreeMap<String, RecordId> =
        batch.iter().map(|r| (r.title.clone(), r.id)).collect();
    let mut foreign: BTreeMap<String, BTreeMap<String, RecordId>> = BTreeMap::new();
    let mut unresolved: Vec<String> = Vec::new();
    let mut linked = 0usize;
    for (i, rel, target) in pending_links {
        let (target_brain, title) = match target.split_once(':') {
            Some((b, t)) if state.registry.get(b.trim()).await.is_ok() => {
                (b.trim().to_string(), t.trim().to_string())
            }
            _ => (brain_name.to_string(), target.clone()),
        };
        let rid = if target_brain == brain_name {
            batch_ids
                .get(&title)
                .or_else(|| existing.get(&title))
                .copied()
        } else {
            if !foreign.contains_key(&target_brain) {
                let b = state.registry.get(&target_brain).await?;
                let snap = b.snapshot().await?;
                let m = snap
                    .scan()
                    .await?
                    .iter()
                    .filter(|r| !r.tombstone)
                    .map(|r| (r.title.clone(), r.id))
                    .collect();
                foreign.insert(target_brain.clone(), m);
            }
            foreign[&target_brain].get(&title).copied()
        };
        match rid {
            Some(record) => {
                batch[i].links.push(Link {
                    rel,
                    to: RecordRef {
                        brain: target_brain,
                        record,
                    },
                    note: None,
                });
                linked += 1;
            }
            None => unresolved.push(target),
        }
    }

    let imported = batch.len();
    if !batch.is_empty() {
        brain
            .apply_batch(
                Op::Import,
                job_actor(state, "seed:corpus"),
                Some("import_corpus".into()),
                batch,
                Utc::now(),
            )
            .await?;
    }
    Ok(json!({
        "imported": imported, "skipped": skipped, "files": file_count, "tier": "seed",
        "links": linked, "unresolved_links": unresolved,
    }))
}

/// Deep nesting in a corpus is a config smell; with the symlink skip this
/// bounds the walk outright.
const MAX_CORPUS_DEPTH: usize = 16;

fn collect_markdown(path: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    collect_markdown_at(path, out, 0)
}

fn collect_markdown_at(path: &Path, out: &mut Vec<std::path::PathBuf>, depth: usize) -> Result<()> {
    if path.is_file() {
        // READMEs document the corpus directory; they are not corpus.
        if path.extension().is_some_and(|e| e == "md")
            && !path
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("readme"))
        {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    if path.is_dir() {
        // `is_dir` follows symlinks: a link back to an ancestor would recurse
        // until stack overflow (process abort). Walk only real directories
        // found during the walk; an explicitly passed source (depth 0) may
        // itself be a symlink — it resolves once and cannot cycle alone.
        if depth > 0 && std::fs::symlink_metadata(path)?.file_type().is_symlink() {
            tracing::warn!(path = %path.display(), "skipping symlinked directory in corpus walk");
            return Ok(());
        }
        if depth >= MAX_CORPUS_DEPTH {
            tracing::warn!(path = %path.display(), "corpus walk hit depth cap {MAX_CORPUS_DEPTH}; skipping");
            return Ok(());
        }
        let mut entries: Vec<_> = std::fs::read_dir(path)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        entries.sort();
        for e in entries {
            collect_markdown_at(&e, out, depth + 1)?;
        }
    }
    Ok(())
}

/// Minimal YAML frontmatter: `key: value` lines between `---` fences.
/// Scalar values have surrounding matched single/double quotes stripped —
/// a title `"Maintenance job: dream"` imports as `Maintenance job: dream`
/// (observed-live bug: titles with colons land quoted from YAML serialisers).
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
            let v = v.trim();
            let v = strip_scalar_quotes(v);
            meta.insert(k.trim().to_string(), v.to_string());
        }
    }
    let body = rest[end + 4..].trim_start_matches('\n');
    (meta, body)
}

/// Strip a single matched pair of surrounding `"…"` or `'…'` quotes.
fn strip_scalar_quotes(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}
