//! The §9 tool surface, implemented against brain-core/brain-embed.
//! Handlers take JSON args and return JSON — the MCP layer (mcp.rs) is a
//! thin JSON-RPC shell around `call_tool`, per §7.2's "protocol confined
//! to one module" rule (inverted: tools know nothing of the protocol).

use std::path::Path;
use std::sync::Arc;

use brain_core::config::{BrainConfig, BrainManifest};
use brain_core::error::{BrainError, Result};
use brain_core::export::{
    export_brain, import_brain, Audience, ExportOptions, ImportMode, Layout, TierFilter,
};
use brain_core::journal::{Actor, Op};
use brain_core::record::{Evidence, Kind, Link, Origin, Record, RecordId, Tier};
use brain_core::store::Snapshot;
use brain_embed::locus::LocusState;
use brain_embed::retrieval::{
    self, expand_dependencies, expand_neighbors, expand_outline, expand_section, Filter, ThinkArgs,
};
use chrono::Utc;
use serde_json::{json, Value};

use crate::state::{AppState, Session};

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Shared with mcp.rs's scope checks — the scope gate and the handler must
/// parse the same bytes the same way, or their divergence becomes a scope
/// bypass.
pub(crate) fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Record ids arrive both bare and as the `brain:ulid` refs think returns
/// (§5.6) — accept either everywhere an id is taken. The prefix doubles as
/// the brain context for sessionless (static-header) clients.
fn split_ref(raw: &str) -> Result<(Option<String>, RecordId)> {
    let (prefix, ulid) = match raw.rsplit_once(':') {
        Some((brain, ulid)) => (Some(brain.to_string()), ulid),
        None => (None, raw),
    };
    let id = ulid
        .parse()
        .map_err(|_| BrainError::InvalidConfig(format!("bad record id {raw:?}")))?;
    Ok((prefix, id))
}

/// The closed §3.3 kind vocabulary, as clients spell it. Kept next to
/// `parse_kind` so the refusal can teach the whole list instead of making
/// callers discover it by trial (each name is parse-checked by a unit test).
const KIND_NAMES: &str =
    "fact, procedure, insight, decision, metric, episode, source, skill, persona";

fn parse_kind(k: &str) -> Result<Kind> {
    serde_json::from_value(Value::String(k.to_string())).map_err(|_| {
        BrainError::InvalidConfig(format!("unknown kind {k:?} (valid kinds: {KIND_NAMES})"))
    })
}

const EVIDENCE_SHAPE: &str = r#"{"type": "file|command|url|notebook|transcript", "ref": "...", "note"?: "...", "expect"?: "..."}"#;
const LINK_SHAPE: &str = r#"{"rel": "requires|produces|part_of|see_also|contradicts", "to": "brain:ulid", "note"?: "..."}"#;

/// Malformed evidence items are a hard refusal, not a silent drop (§9:
/// machine-readable reasons). A dropped item lands the record with empty
/// evidence — `needs_evidence` fires, confidence halves, and the writer
/// gets no signal that the shape (not the grounding) was the problem.
fn parse_evidence(v: &Value) -> Result<Vec<Evidence>> {
    let Some(raw) = v.get("evidence") else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or_else(|| {
        BrainError::InvalidConfig(format!(
            "evidence must be an array of {EVIDENCE_SHAPE} items"
        ))
    })?;
    items
        .iter()
        .enumerate()
        .map(|(i, e)| {
            serde_json::from_value(e.clone()).map_err(|err| {
                BrainError::InvalidConfig(format!(
                    "evidence[{i}] malformed ({err}); expected {EVIDENCE_SHAPE}"
                ))
            })
        })
        .collect()
}

/// Same refusal contract as `parse_evidence`: a link that fails to parse is
/// an error naming the item, never a silently thinner graph (§3.3 edges are
/// load-bearing). `Link` deserializes the wire shape directly — `rel` is the
/// closed vocab, `to` a `brain:ulid` ref (serde `try_from = "String"`).
fn parse_links(v: &Value) -> Result<Vec<Link>> {
    let Some(raw) = v.get("links") else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or_else(|| {
        BrainError::InvalidConfig(format!("links must be an array of {LINK_SHAPE} items"))
    })?;
    items
        .iter()
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_value::<Link>(l.clone()).map_err(|err| {
                BrainError::InvalidConfig(format!(
                    "links[{i}] malformed ({err}); expected {LINK_SHAPE}"
                ))
            })
        })
        .collect()
}

fn actor(state: &AppState, session: Option<&Session>, job: Option<&str>) -> Actor {
    Actor {
        host: state.hostname.clone(),
        session: session.map(|s| s.id.clone()),
        agent: "mcp-client".into(),
        // A scoped job token carries its job identity into every write so
        // the §13.2 provenance gate never mistakes a runner for a human.
        job: job.map(str::to_string),
    }
}

fn origin(state: &AppState, session: Option<&Session>, job: Option<&str>) -> Origin {
    let a = actor(state, session, job);
    Origin {
        host: a.host,
        agent: a.agent,
        session: a.session,
        job: a.job,
    }
}

/// Dispatch one §9 tool call within an (optional) session context. `job` is
/// the scoped-token job identity when the caller authenticated with one —
/// threaded into every write's actor so the §13.2 provenance gate sees
/// runner writes as non-interactive.
pub async fn call_tool(
    state: &Arc<AppState>,
    session_id: Option<&str>,
    job: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<Value> {
    // attach_brains creates sessions; everything else resolves one.
    if name == "attach_brains" {
        return attach_brains(state, args).await;
    }
    let session = match session_id {
        Some(id) => Some(state.session(id).await?),
        None => None,
    };

    match name {
        "learn" => learn(state, session.as_ref(), job, args).await,
        "think" => think(state, session.as_ref(), job, args).await,
        "expand" => expand(state, session.as_ref(), args).await,
        "relearn" => relearn(state, session.as_ref(), job, args).await,
        "forget" => forget(state, session.as_ref(), job, args).await,
        "feedback" => feedback(state, session.as_ref(), job, args).await,
        "detach_brains" => detach(state, session, args).await,
        "list_brains" => list_brains(state).await,
        "create_brain" => create_brain(state, args).await,
        "brain_status" => brain_status(state, args).await,
        "export_brain" => export(state, session.as_ref(), args).await,
        "import_brain" => import(state, session.as_ref(), args).await,
        "suggest_brains" => suggest_brains(state, session.as_ref(), args).await,
        "maintenance" => crate::maintenance::maintenance(state, args).await,
        "import_corpus" => crate::maintenance::import_corpus(state, args).await,
        other => Err(BrainError::InvalidConfig(format!("unknown tool {other:?}"))),
    }
}

async fn attach_brains(state: &Arc<AppState>, args: &Value) -> Result<Value> {
    let mut brains = strings(args, "brains");
    if brains.is_empty() {
        // §8.2 discovery: walk up from cwd to the repo's .braind/brain.toml
        // and attach that brain plus its declared attach list. A committed
        // brain.toml naming an unregistered brain is the auto-create
        // declaration (§8.5) when policy allows.
        if let Some(cwd) = s(args, "cwd") {
            let mut dir = Some(std::path::PathBuf::from(&cwd));
            while let Some(d) = dir {
                let bt = d.join(".braind").join("brain.toml");
                if let Ok(raw) = std::fs::read_to_string(&bt) {
                    if let Ok(cfg) = BrainConfig::from_toml(&raw) {
                        if state.registry.get(&cfg.name).await.is_err()
                            && state.config.registry.auto_create
                        {
                            state
                                .registry
                                .create(&cfg.name, cfg.scope, cfg.parent.clone())
                                .await?;
                        }
                        if state.registry.get(&cfg.name).await.is_ok() {
                            brains.push(cfg.name.clone());
                        }
                        for a in &cfg.attach {
                            if !brains.contains(a) && state.registry.get(a).await.is_ok() {
                                brains.push(a.clone());
                            }
                        }
                    }
                    break;
                }
                dir = d.parent().map(|p| p.to_path_buf());
            }
        }
        // Configured global defaults (§8.2), deduped after discovery.
        for b in &state.config.defaults.attach {
            if !brains.contains(b) && state.registry.get(b).await.is_ok() {
                brains.push(b.clone());
            }
        }
    }
    // Validate all exist.
    for b in &brains {
        state.registry.get(b).await?;
    }
    if brains.is_empty() {
        return Err(BrainError::InvalidConfig(
            "no brains to attach: pass {\"brains\": [...]} or create some".into(),
        ));
    }
    // write_target must be one of the attached brains: a session whose
    // target sits outside its attach set defers the failure to learn-time —
    // or worse, becomes an out-of-grant write path when a scoped job token
    // later rides this session (mcp.rs checks the attach set against the
    // grant; the target must be inside it).
    let write_target = s(args, "write_target").unwrap_or_else(|| brains[0].clone());
    if !brains.contains(&write_target) {
        return Err(BrainError::InvalidConfig(format!(
            "write_target {write_target:?} is not among the attached brains {brains:?}"
        )));
    }
    let session = state.create_session(brains, write_target).await?;
    Ok(json!({
        "session_id": session.id,
        "brains": session.brains,
        "write_target": session.write_target,
    }))
}

fn require(session: Option<&Session>) -> Result<&Session> {
    session.ok_or_else(|| {
        BrainError::SessionExpired(
            "missing X-Braind-Session (static-header clients: pass explicit brains/brain args, or brain:ulid ids)".into(),
        )
    })
}

/// Brains context for id-taking tools. Session brains when attached; a
/// `brain:` ref prefix extends (or, sessionless, *is*) the search scope —
/// this is how static-header clients act on refs think handed them. Job
/// tokens can't ride the prefix out of scope: mcp.rs checks ref prefixes
/// against the token's grant before dispatch.
fn scope_brains(prefix: Option<String>, session: Option<&Session>) -> Result<Vec<String>> {
    let mut brains = session.map(|s| s.brains.clone()).unwrap_or_default();
    if let Some(b) = prefix {
        if !brains.contains(&b) {
            brains.push(b);
        }
    }
    if brains.is_empty() {
        require(session)?;
    }
    Ok(brains)
}

async fn learn(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
) -> Result<Value> {
    // Same refusal contract as relearn's patch: an unknown key silently
    // ignored while the response says success is a lie at the write seam.
    check_known_keys(args, "learn", LEARN_KEYS)?;
    // Explicit brain= works sessionless (static-header clients); only the
    // session write-target default needs an attach.
    let brain_name = match s(args, "brain") {
        Some(b) => b,
        None => require(session)?.write_target.clone(),
    };
    let brain = state.registry.get(&brain_name).await?;

    let kind = parse_kind(&s(args, "kind").unwrap_or_else(|| "fact".into()))?;
    let title =
        s(args, "title").ok_or_else(|| BrainError::InvalidConfig("title required".into()))?;
    let body = s(args, "body").ok_or_else(|| BrainError::InvalidConfig("body required".into()))?;
    let confidence = args
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.7) as f32;

    let mut record = Record::new(
        brain_name.clone(),
        kind,
        title,
        body,
        parse_evidence(args)?,
        confidence,
        origin(state, session, job),
        Utc::now(),
    );
    record.topics = strings(args, "topics");
    record.tags = strings(args, "tags");
    record.links = parse_links(args)?;
    match args.get("tier").and_then(Value::as_str) {
        None | Some("learned") => {}
        Some("seed") => record.tier = Tier::Seed,
        // A typo'd tier silently landing Learned would quietly subject a
        // seed write to evidence decay — refuse like every other closed
        // vocabulary here.
        Some(x) => {
            return Err(BrainError::InvalidConfig(format!(
                "unknown tier {x:?} (valid tiers: seed, learned)"
            )))
        }
    }
    // Tier is settled here — re-evaluate the evidence flag so a seed-tier
    // write is exempt (§12.7); Record::new computed it against the default
    // Learned tier before the tier above was known.
    record.refresh_needs_evidence();

    // Serialize gate+apply against this brain's other handler mutations —
    // two racing learns of the same title must not both pass the gate.
    let _write_guard = state.lock_brain(&brain_name).await;

    // Near-duplicate gate (§9): exact title always; cosine ≥0.95 against
    // the target brain's chunk vectors when an embedder is live. Superseded
    // records don't gate — pointing the writer at a retired record would
    // resurrect exactly what the supersede replaced.
    {
        let snap = brain.snapshot().await?;
        if let Some(dup) = snap
            .records()
            .values()
            .find(|r| !r.tombstone && r.superseded_by.is_none() && r.title == record.title)
        {
            return Ok(json!({"duplicate_of": dup.id.to_string(), "gate": "title"}));
        }
    }
    {
        let emb = &*state.embedder;
        if let Ok(qv) = emb
            .embed_query(&format!("{} {}", record.title, record.body))
            .await
        {
            let idx = state.index_for(std::slice::from_ref(&brain_name)).await?;
            let best = idx
                .chunks
                .iter()
                .filter(|c| !c.dense.is_empty())
                .map(|c| (c.record, cosine(&qv, &c.dense)))
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((rid, cos)) = best {
                if cos >= 0.95 {
                    return Ok(json!({
                        "duplicate_of": rid.to_string(),
                        "gate": "cosine",
                        "similarity": cos,
                    }));
                }
            }
        }
    }

    let id = record.id;
    brain
        .apply(
            Op::Learn,
            actor(state, session, job),
            s(args, "reason"),
            record.clone(),
            Utc::now(),
        )
        .await?;
    Ok(json!({"id": id.to_string(), "brain": brain_name, "needs_evidence": record.needs_evidence}))
}

async fn think(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
) -> Result<Value> {
    let brains = {
        let explicit = strings(args, "brains");
        if explicit.is_empty() {
            require(session)?.brains.clone()
        } else {
            explicit
        }
    };
    let idx = state.index_for(&brains).await?;

    // n=0 would page forever without progress (empty results, truncated:
    // true, non-advancing cursor) — refuse loudly.
    if args.get("n").and_then(Value::as_u64) == Some(0) {
        return Err(BrainError::InvalidConfig(
            "n must be >= 1 (omit it for the default)".into(),
        ));
    }
    let filter = args.get("filter").cloned().unwrap_or(Value::Null);
    let targs = ThinkArgs {
        query: s(args, "query")
            .ok_or_else(|| BrainError::InvalidConfig("query required".into()))?,
        n: args.get("n").and_then(Value::as_u64).map(|n| n as usize),
        filter: Filter {
            kind: s(&filter, "kind").map(|k| parse_kind(&k)).transpose()?,
            topics: strings(&filter, "topics"),
            tags: strings(&filter, "tags"),
            min_confidence: filter
                .get("min_confidence")
                .and_then(Value::as_f64)
                .map(|f| f as f32),
        },
        within_record: args
            .get("within")
            .and_then(|w| w.get("record"))
            .and_then(Value::as_str)
            .map(|r| r.parse::<RecordId>())
            .transpose()
            .map_err(|_| BrainError::InvalidConfig("bad within.record id".into()))?,
        within_topic: args
            .get("within")
            .and_then(|w| w.get("topic"))
            .and_then(Value::as_str)
            .map(str::to_string),
        include_stale: args
            .get("include_stale")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        budget_tokens: args
            .get("budget_tokens")
            .and_then(Value::as_u64)
            .map(|b| b as usize),
        offset: args.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize,
        focus_brain: match s(args, "focus") {
            Some(f) if !brains.contains(&f) => {
                return Err(BrainError::InvalidConfig(format!(
                    "focus brain {f:?} is not among the searched brains"
                )))
            }
            f => f,
        },
    };
    let mut resp = retrieval::think(&idx, &*state.embedder, &*state.encoder, &targs)
        .await
        .map_err(|e| BrainError::InvalidConfig(format!("think: {e}")))?;

    // Locus telemetry (§10.3): a focused think observes the query against the
    // focus brain's query-stream locus — drift/seam/anchor readings ride the
    // focus report. Same inline-on-the-read-path posture as the access bump
    // below: one small sidecar write, only when `focus:` was named. Advisory
    // telemetry throughout — a failure here never fails the think.
    //
    // Full-auth only: a scoped job token's think is an unrestricted READ
    // (§7.3), and the locus write must not ride it — a job focusing a brain
    // outside its grant would otherwise mutate that brain's sidecar through
    // the read surface. Jobs are also the wrong stream semantically: the
    // locus models the *agents'* focused attention for dispatch routing, and
    // maintenance queries (dream, dedupe, synthesize) would pollute it even
    // in-scope.
    if let (Some(fb), None) = (&targs.focus_brain, job) {
        if let Some(telemetry) = observe_locus(state, fb, &resp.query_dense).await {
            if let Some(fr) = resp.focus.as_mut() {
                fr.locus = Some(telemetry);
            }
        }
    }

    // Access telemetry: async off the read path per §6 — v0 applies the
    // aggregate bump inline post-response assembly (single-process, cheap).
    Ok(serde_json::to_value(&resp)?)
}

/// Observe one focused query against the brain's query-stream locus and
/// return the drift telemetry (§10.3). Advisory throughout — any failure
/// returns None and never fails the think that carried it.
async fn observe_locus(
    state: &Arc<AppState>,
    focus_brain: &str,
    query_dense: &[f32],
) -> Option<brain_embed::locus::LocusTelemetry> {
    if query_dense.is_empty() {
        return None;
    }
    let brain = state.registry.get(focus_brain).await.ok()?;
    // Anchor = the manifest centroid under the §5.1 geometry guard — it
    // moves only on explicit manifest refresh, so refreshing after curation
    // IS re-pinning the anchor (the reconciliation act).
    let anchor = read_manifest(&brain.dir).and_then(|m| match (m.centroid, m.encoder) {
        (Some(c), Some(e)) if &e == state.embedder.id() => Some(c),
        _ => None,
    });
    let (telemetry, snapshot) = {
        let mut loci = state.loci.lock().await;
        let st = loci.entry(focus_brain.to_string()).or_insert_with(|| {
            read_locus(&brain.dir).unwrap_or_else(|| LocusState::new(state.embedder.id().clone()))
        });
        if st.encoder != *state.embedder.id() {
            // §5.1: geometries never mix — a model swap resets the locus
            // rather than blending vector spaces.
            *st = LocusState::new(state.embedder.id().clone());
        }
        let t = st.observe(query_dense, anchor.as_deref(), &state.config.locus);
        (t, st.clone())
    };
    // Persist OUTSIDE the loci lock: the sidecar write is disk IO, and under
    // the lock it serialized every focused think on every brain behind one
    // file write. Two concurrent observers may race the sidecar (whole-file
    // atomic rename, last-writer-wins, possibly one step stale) — acceptable
    // for telemetry: the in-memory locus stays authoritative until restart.
    persist_locus(&brain.dir, &snapshot);
    Some(telemetry)
}

async fn expand(state: &Arc<AppState>, session: Option<&Session>, args: &Value) -> Result<Value> {
    let (prefix, id) =
        split_ref(&s(args, "id").ok_or_else(|| BrainError::InvalidConfig("id required".into()))?)?;
    let brains = scope_brains(prefix, session)?;

    // view=record is the terminal disclosure step (§5.6): the exact stored
    // record — body, evidence, links, confidence — read from the store
    // snapshot, not the chunk index (chunking strips headers into
    // breadcrumbs, so the body is unreconstructable from chunks). This is
    // what makes a whole-body relearn patch preparable over MCP instead of
    // via brainctl on the daemon host. Same JSON `brainctl show` prints.
    if s(args, "view").as_deref() == Some("record") {
        let (_, record) = find_record(state, &brains, id).await?;
        return Ok(serde_json::to_value(&record)?);
    }

    let idx = state.index_for(&brains).await?;
    let view = match s(args, "view").as_deref() {
        Some("outline") => expand_outline(&idx, id),
        Some("dependencies") => expand_dependencies(&idx, id),
        // An unrecognized view must not silently fall through to chunk
        // neighbors — the caller asked for a shape and would misread the
        // default's as it (same refusal contract as unknown patch keys).
        Some(other) => {
            return Err(BrainError::InvalidConfig(format!(
                "unknown view {other:?} (valid views: outline, dependencies, record; omit view for chunk neighbors)"
            )))
        }
        // Bind the string here, not `.is_some()` + `.unwrap()`: a non-string
        // `section` (e.g. a number) was a caller-triggerable handler panic.
        None if args.get("section").is_some() => {
            let Some(section) = s(args, "section") else {
                return Err(BrainError::InvalidConfig(
                    "section must be a string (the markdown heading to expand)".into(),
                ));
            };
            expand_section(
                &idx,
                id,
                &section,
                args.get("budget_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(4096) as usize,
            )
        }
        None => expand_neighbors(
            &idx,
            id,
            args.get("chunk").and_then(Value::as_u64).unwrap_or(0) as usize,
            args.get("n").and_then(Value::as_u64).unwrap_or(2) as usize,
        ),
    };
    Ok(serde_json::to_value(&view)?)
}

/// relearn is two distinct operations behind one tool name — dispatch here,
/// mechanics in `supersede`/`patch_in_place`.
async fn relearn(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
) -> Result<Value> {
    let (brain, record, _write_guard) = resolve_record_locked(state, session, args).await?;
    if let Some(new) = args.get("supersede_with") {
        supersede(state, session, job, args, &brain, record, new).await
    } else {
        patch_in_place(state, session, job, args, &brain, record).await
    }
}

/// Supersede: insert a new record pointing back, mark the old (§9).
#[allow(clippy::too_many_arguments)]
async fn supersede(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
    brain: &Arc<brain_core::brain::Brain>,
    mut record: Record,
    new: &Value,
) -> Result<Value> {
    check_known_keys(new, "supersede_with", SUPERSEDE_KEYS)?;
    let mut replacement = Record::new(
        record.brain.clone(),
        new.get("kind")
            .and_then(Value::as_str)
            .map(parse_kind)
            .transpose()?
            .unwrap_or(record.kind),
        s(new, "title").unwrap_or_else(|| record.title.clone()),
        s(new, "body").unwrap_or_else(|| record.body.clone()),
        parse_evidence(new)?,
        new.get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(record.confidence as f64) as f32,
        origin(state, session, job),
        Utc::now(),
    );
    replacement.topics = record.topics.clone();
    replacement.links = parse_links(new)?;
    replacement.tier = record.tier; // tier inheritance (§12.7)
                                    // Tier is now settled: re-evaluate needs_evidence so a seed-tier
                                    // successor keeps the §12.7 exemption. learn / patch / import_corpus
                                    // all refresh here; supersede was the one settled-tier path that didn't.
    replacement.refresh_needs_evidence();
    replacement.supersedes = Some(record.id);
    let old_id = record.id;
    record.superseded_by = Some(replacement.id);
    record.updated_at = Utc::now();
    let new_id = replacement.id;
    brain
        .apply_batch(
            Op::Relearn,
            actor(state, session, job),
            s(args, "reason"),
            vec![replacement, record],
            Utc::now(),
        )
        .await?;
    Ok(json!({"superseded": old_id.to_string(), "id": new_id.to_string()}))
}

/// In-place patch. Keys are validated up front and echoed back as
/// `applied_keys` (§9 machine-readable reasons): an ignored key that still
/// answers {patched: true} is a success-shaped lie at the exact seam agents
/// trust with corrections.
async fn patch_in_place(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
    brain: &Arc<brain_core::brain::Brain>,
    mut record: Record,
) -> Result<Value> {
    let patch = args.get("patch").ok_or_else(|| {
        BrainError::InvalidConfig("relearn requires patch or supersede_with".into())
    })?;
    check_known_keys(patch, "patch", PATCH_KEYS)?;
    // body / append_body / section are three ways to write the body — at
    // most one may appear, or the outcome is order-dependent and ambiguous.
    let body_modes = ["body", "append_body", "section"]
        .iter()
        .filter(|k| patch.get(*k).is_some())
        .count();
    if body_modes > 1 {
        return Err(BrainError::InvalidConfig(
            "patch may carry at most one of body (whole-body replace), append_body, or section (section replace)".into(),
        ));
    }
    let mut applied: Vec<&str> = Vec::new();
    let mut apply = |k: &'static str| applied.push(k);
    if let Some(t) = s(patch, "title") {
        record.title = t;
        apply("title");
    }
    if let Some(b) = s(patch, "body") {
        record.body = b;
        apply("body");
    }
    if let Some(b) = s(patch, "append_body") {
        record.body = format!("{}\n\n{b}", record.body);
        apply("append_body");
    }
    if let Some(sec) = patch.get("section") {
        check_known_keys(sec, "patch.section", SECTION_KEYS)?;
        let heading = s(sec, "heading").ok_or_else(|| {
            BrainError::InvalidConfig(
                "patch.section requires heading (the markdown heading naming the section)".into(),
            )
        })?;
        let new_body = s(sec, "body").ok_or_else(|| {
            BrainError::InvalidConfig(
                "patch.section requires body (the replacement section text)".into(),
            )
        })?;
        record.body = replace_section(&record.body, &heading, &new_body)?;
        apply("section");
    }
    if let Some(c) = patch.get("confidence").and_then(Value::as_f64) {
        // Same clamp Record::new applies — an unclamped patch (5.0, -3.0)
        // would dominate or invert the §5.3 blend forever.
        record.confidence = (c as f32).clamp(0.0, 1.0);
        apply("confidence");
    }
    if patch.get("tags").is_some() {
        record.tags = strings(patch, "tags");
        apply("tags");
    }
    if patch.get("topics").is_some() {
        record.topics = strings(patch, "topics");
        apply("topics");
    }
    if patch.get("evidence").is_some() {
        record.evidence = parse_evidence(patch)?;
        apply("evidence");
    }
    if patch.get("links").is_some() {
        record.links = parse_links(patch)?;
        apply("links");
    }
    record.refresh_needs_evidence();
    record.updated_at = Utc::now();
    let id = record.id;
    brain
        .apply(
            Op::Relearn,
            actor(state, session, job),
            s(args, "reason"),
            record,
            Utc::now(),
        )
        .await?;
    Ok(json!({"id": id.to_string(), "patched": true, "applied_keys": applied}))
}

/// The keys `learn` accepts — anything else is refused by
/// `check_known_keys`, never ignored.
const LEARN_KEYS: &[&str] = &[
    "title",
    "body",
    "kind",
    "topics",
    "tags",
    "evidence",
    "links",
    "brain",
    "confidence",
    "tier",
    "reason",
];

/// The keys relearn's in-place patch applies — anything else is refused by
/// `check_known_keys`, never ignored.
const PATCH_KEYS: &[&str] = &[
    "title",
    "body",
    "append_body",
    "section",
    "confidence",
    "tags",
    "topics",
    "evidence",
    "links",
];

/// The keys `patch.section` accepts (the §9 gap-6 section-level body patch):
/// `heading` names the section, `body` is its replacement content.
const SECTION_KEYS: &[&str] = &["heading", "body"];

/// Replace one markdown section's content in place, matched by heading text
/// (case-insensitive, exact after stripping `#`s and whitespace). The heading
/// line is preserved; everything from the line after it up to the next heading
/// of the same or a higher level (or the end of the body) is replaced with
/// `new_content`. Refuses loudly when the heading is missing or ambiguous —
/// never a silent no-op, so an agent's correction can't quietly land nowhere.
fn replace_section(body: &str, heading: &str, new_content: &str) -> Result<String> {
    let want = heading.trim().trim_start_matches('#').trim().to_lowercase();
    // Heading level (1..=6 leading '#') iff whitespace follows them (CommonMark).
    let level_of = |line: &str| -> Option<usize> {
        let hashes = line.len() - line.trim_start_matches('#').len();
        (1..=6)
            .contains(&hashes)
            .then_some(hashes)
            .filter(|_| line[hashes..].starts_with([' ', '\t']))
    };
    let text_of = |line: &str| line.trim_start_matches('#').trim().to_lowercase();

    let lines: Vec<&str> = body.lines().collect();
    let heads: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| level_of(l).is_some() && text_of(l) == want)
        .map(|(i, _)| i)
        .collect();
    let start = match heads.as_slice() {
        [i] => *i,
        [] => {
            return Err(BrainError::InvalidConfig(format!(
                "patch.section heading {heading:?} not found in the record body \
                 (expand view=record to see its exact headings)"
            )))
        }
        many => {
            return Err(BrainError::InvalidConfig(format!(
                "patch.section heading {heading:?} is ambiguous — {} sections match; \
                 rename them or use a whole-body patch",
                many.len()
            )))
        }
    };
    let level = level_of(lines[start]).unwrap();
    // The section ends at the next heading of the same or a higher level.
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, l)| level_of(l).is_some_and(|lv| lv <= level))
        .map(|(i, _)| i)
        .unwrap_or(lines.len());

    let mut result = String::new();
    for line in &lines[..=start] {
        result.push_str(line);
        result.push('\n');
    }
    result.push('\n');
    result.push_str(new_content.trim_matches('\n'));
    result.push('\n');
    if end < lines.len() {
        result.push('\n');
        for line in &lines[end..] {
            result.push_str(line);
            result.push('\n');
        }
    }
    Ok(result.trim_end_matches('\n').to_string())
}

/// The keys `supersede_with` applies to the replacement record. `topics` is
/// deliberately absent: the replacement inherits the superseded record's
/// topics (patch the new record afterwards to re-topic it).
const SUPERSEDE_KEYS: &[&str] = &["kind", "title", "body", "confidence", "evidence", "links"];

/// Refuse unknown keys loudly, naming the valid set. Also refuses a
/// non-object payload, which the old key-by-key probing silently no-op'd.
fn check_known_keys(v: &Value, what: &str, known: &[&str]) -> Result<()> {
    let obj = v.as_object().ok_or_else(|| {
        BrainError::InvalidConfig(format!(
            "{what} must be an object (valid keys: {})",
            known.join(", ")
        ))
    })?;
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !known.contains(k))
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(BrainError::InvalidConfig(format!(
            "unknown {what} key(s) {unknown:?} (valid keys: {})",
            known.join(", ")
        )))
    }
}

async fn forget(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
) -> Result<Value> {
    let (brain, mut record, _write_guard) = resolve_record_locked(state, session, args).await?;
    let id = record.id;
    let hard = args.get("hard").and_then(Value::as_bool).unwrap_or(false);
    record.tombstone = true;
    record.updated_at = Utc::now();
    let op = if hard { Op::Purge } else { Op::Forget };
    brain
        .apply(
            op,
            actor(state, session, job),
            s(args, "reason"),
            record,
            Utc::now(),
        )
        .await?;
    Ok(json!({"id": id.to_string(), "hard": hard}))
}

/// The closed feedback vocabulary (§5.3 utility targets). An unknown outcome
/// must refuse: `utility_update` maps anything unrecognized to the
/// `misleading` target AND the handler wipes verification age — a typo'd
/// "Used" would silently punish every listed record.
const OUTCOMES: &[&str] = &["used", "misleading", "stale"];

async fn feedback(
    state: &Arc<AppState>,
    session: Option<&Session>,
    job: Option<&str>,
    args: &Value,
) -> Result<Value> {
    let outcome =
        s(args, "outcome").ok_or_else(|| BrainError::InvalidConfig("outcome required".into()))?;
    if !OUTCOMES.contains(&outcome.as_str()) {
        return Err(BrainError::InvalidConfig(format!(
            "unknown outcome {outcome:?} (valid outcomes: {})",
            OUTCOMES.join(", ")
        )));
    }
    // Resolve every ref first, grouped per brain — the batch then commits
    // once per brain (one journal fsync + one store rewrite) instead of once
    // per id, and a partial failure can no longer leave some ids applied
    // behind an error that suggests none were.
    let mut by_brain: std::collections::BTreeMap<String, Vec<RecordId>> =
        std::collections::BTreeMap::new();
    let mut updated = Vec::new();
    for id_str in strings(args, "ids") {
        let (prefix, id) = split_ref(&id_str)?;
        let (brain, _) = find_record(state, &scope_brains(prefix, session)?, id).await?;
        by_brain.entry(brain.name.clone()).or_default().push(id);
        updated.push(id_str);
    }
    for (brain_name, ids) in by_brain {
        let brain = state.registry.get(&brain_name).await?;
        // Under the handler mutation lock, re-read each record so the EMA
        // starts from committed state (feedback is high-frequency in
        // orchestrated runs — the lost-update race is real here).
        let _write_guard = state.lock_brain(&brain_name).await;
        let mut batch = Vec::with_capacity(ids.len());
        for id in ids {
            let mut record = brain.get(id).await?.ok_or(BrainError::RecordNotFound(id))?;
            record.utility = retrieval::utility_update(record.utility, &outcome, 0.3);
            if outcome != "used" {
                // Misleading/stale queue re-ground (§9): decay verification age.
                record.last_verified_at = None;
            }
            // Feedback is telemetry, not a content edit — deliberately does NOT
            // bump updated_at. Bumping it would leak usage into the git-native
            // repo export (churning checked-in files on usage-only activity) and
            // would freshen the effective_confidence decay anchor of
            // never-verified records.
            batch.push(record);
        }
        brain
            .apply_batch(
                Op::Relearn,
                actor(state, session, job),
                Some(format!("feedback: {outcome}")),
                batch,
                Utc::now(),
            )
            .await?;
    }
    Ok(json!({"updated": updated, "outcome": outcome}))
}

async fn detach(state: &Arc<AppState>, session: Option<Session>, args: &Value) -> Result<Value> {
    let mut sess = session.ok_or_else(|| BrainError::SessionExpired("missing session".into()))?;
    let remove = strings(args, "brains");
    sess.brains.retain(|b| !remove.contains(b));
    if sess.brains.is_empty() {
        return Err(BrainError::InvalidConfig(
            "cannot detach the last brain".into(),
        ));
    }
    if remove.contains(&sess.write_target) {
        sess.write_target = sess.brains[0].clone();
    }
    let out = json!({"brains": sess.brains, "write_target": sess.write_target});
    state.update_session(sess).await?;
    Ok(out)
}

async fn list_brains(state: &Arc<AppState>) -> Result<Value> {
    let mut out = Vec::new();
    for name in state.registry.list().await {
        let brain = state.registry.get(&name).await?;
        let all = brain.snapshot().await?.records();
        out.push(json!({
            "name": name,
            "scope": format!("{:?}", brain.config.scope).to_lowercase(),
            "records": all.values().filter(|r| !r.tombstone).count(),
            "tombstones": all.values().filter(|r| r.tombstone).count(),
            "version": brain.version().await,
        }));
    }
    Ok(json!({"brains": out}))
}

async fn create_brain(state: &Arc<AppState>, args: &Value) -> Result<Value> {
    let name = s(args, "name").ok_or_else(|| BrainError::InvalidConfig("name required".into()))?;
    let scope = match s(args, "scope").as_deref() {
        None | Some("global") => brain_core::config::BrainScope::Global,
        Some("project") => brain_core::config::BrainScope::Project,
        Some("plan") => brain_core::config::BrainScope::Plan,
        Some(x) => return Err(BrainError::InvalidConfig(format!("unknown scope {x:?}"))),
    };
    state
        .registry
        .create(&name, scope, s(args, "parent"))
        .await?;
    Ok(json!({"created": name}))
}

async fn brain_status(state: &Arc<AppState>, args: &Value) -> Result<Value> {
    let name =
        s(args, "brain").ok_or_else(|| BrainError::InvalidConfig("brain required".into()))?;
    let brain = state.registry.get(&name).await?;
    let all = brain.snapshot().await?.records();
    let now = Utc::now();
    let mut by_kind = serde_json::Map::new();
    for r in all.values() {
        let k = format!("{:?}", r.kind).to_lowercase();
        let e = by_kind.entry(k).or_insert(json!(0));
        *e = json!(e.as_u64().unwrap_or(0) + 1);
    }
    let (seq, hash) = brain.journal_head().await;
    let mut out = json!({
        "brain": name,
        "records": all.len(),
        "live": all.values().filter(|r| !r.tombstone).count(),
        "needs_evidence": all.values().filter(|r| r.needs_evidence).count(),
        "stale": all.values().filter(|r| r.effective_confidence(now) < 0.5 * r.confidence).count(),
        "seed_tier": all.values().filter(|r| r.tier == Tier::Seed).count(),
        "by_kind": by_kind,
        "version": brain.version().await,
        "journal_head": {"seq": seq - 1, "hash": hash},
    });
    // Include manifest summary when present (§5.5 region manifests/leads).
    if let Some(m) = read_manifest(&brain.dir) {
        out["manifest"] = json!({
            "record_count": m.record_count,
            "tombstones": m.tombstones,
            "top_topics": m.top_topics,
            "top_tags": m.top_tags,
            "has_centroid": m.centroid.is_some(),
            "centroid_dim": m.centroid.as_ref().map(|v| v.len()),
            "encoder": m.encoder,
            "refreshed_at": m.refreshed_at,
        });
    }
    // Include the query-stream locus summary when present (§10.3): how much
    // focused attention this brain has seen and when — the orchestrator's
    // dashboard reading; the per-query drift rides think's focus report.
    if let Some(l) = read_locus(&brain.dir) {
        let (recent_mean, recent_sd) = {
            let w: Vec<f32> = l.drift_window.iter().copied().collect();
            if w.is_empty() {
                (None, None)
            } else {
                let n = w.len() as f32;
                let mean = w.iter().sum::<f32>() / n;
                let var = w.iter().map(|d| (d - mean) * (d - mean)).sum::<f32>() / n;
                (Some(mean), Some(var.sqrt()))
            }
        };
        out["locus"] = json!({
            "observations": l.observations,
            "updated_at": l.updated_at,
            "recent_drift_mean": recent_mean,
            "recent_drift_sd": recent_sd,
        });
    }
    Ok(out)
}

async fn export(state: &Arc<AppState>, _session: Option<&Session>, args: &Value) -> Result<Value> {
    let name =
        s(args, "brain").ok_or_else(|| BrainError::InvalidConfig("brain required".into()))?;
    let brain = state.registry.get(&name).await?;
    // Hold the handler mutation lock: the export copies journal segments,
    // and a concurrent handler write mid-copy would tear the copied WAL.
    let _write_guard = state.lock_brain(&name).await;
    let out = s(args, "out")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| brain_core::export::default_export_dir(&brain));
    let opts = ExportOptions {
        audience: match s(args, "audience").as_deref() {
            Some("repo") => Audience::Repo,
            _ => Audience::Host,
        },
        tier: match s(args, "tier").as_deref() {
            Some("seed") => TierFilter::SeedOnly,
            _ => TierFilter::All,
        },
        host: std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".into()),
        layout: match s(args, "layout").as_deref() {
            Some("split") => Layout::Split,
            _ => Layout::Jsonl,
        },
    };
    let manifest = export_brain(&brain, &out, &opts).await?;
    Ok(
        json!({"path": out.display().to_string(), "records": manifest.record_count, "tombstones": manifest.tombstone_count}),
    )
}

async fn import(state: &Arc<AppState>, session: Option<&Session>, args: &Value) -> Result<Value> {
    let name =
        s(args, "brain").ok_or_else(|| BrainError::InvalidConfig("brain required".into()))?;
    let brain = state.registry.get(&name).await?;
    // Import is a long read-decide-write transaction against a snapshot;
    // the lock keeps concurrent handler mutations from being clobbered by
    // decisions made against pre-mutation state (TOCTOU).
    let _write_guard = state.lock_brain(&name).await;
    let path = s(args, "path").ok_or_else(|| BrainError::InvalidConfig("path required".into()))?;
    let mode = match s(args, "mode").as_deref() {
        Some("replace") => ImportMode::Replace,
        Some("reconcile") => ImportMode::Reconcile,
        _ => ImportMode::Merge,
    };
    let rep = import_brain(
        &brain,
        std::path::Path::new(&path),
        mode,
        actor(state, session, None),
    )
    .await?;
    Ok(
        json!({"added": rep.added, "updated": rep.updated, "tombstoned": rep.tombstoned, "skipped": rep.skipped}),
    )
}

/// Read the manifest written by `refresh_manifest` (§5.5).
fn read_manifest(brain_dir: &Path) -> Option<BrainManifest> {
    let bytes = std::fs::read(brain_dir.join("manifest.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Read the locus sidecar (§10.3 drift telemetry). Telemetry, not knowledge:
/// not journaled, not exported; a missing or corrupt sidecar just means a
/// fresh locus.
fn read_locus(brain_dir: &Path) -> Option<LocusState> {
    let bytes = std::fs::read(brain_dir.join("locus.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Persist the locus sidecar atomically (temp + rename, same pattern as the
/// manifest). Best-effort: telemetry loss on a failed write is acceptable;
/// failing the think that carried it is not.
fn persist_locus(brain_dir: &Path, locus: &LocusState) {
    let Ok(bytes) = serde_json::to_vec_pretty(locus) else {
        return;
    };
    let tmp = brain_dir.join("locus.json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, brain_dir.join("locus.json"));
    }
}

// One cosine for the workspace (zero-guard policy decided once) — the dedup
// gate and suggest_brains both use the locus module's.
use brain_embed::locus::cosine;

/// Rank unattached brains by region-manifest centroid similarity (§8.5,
/// §5.5). When the embedder is live and the candidate brain's manifest has a
/// centroid with a MATCHING encoder id (§5.1: geometries never mix), rank by
/// `0.7 * cosine(query, centroid) + 0.3 * vocab_overlap`. Fall back to pure
/// vocab overlap per-brain when centroid is absent or the encoder mismatches.
/// Each suggestion carries `ranking_signal: "centroid" | "vocab"`.
async fn suggest_brains(
    state: &Arc<AppState>,
    session: Option<&Session>,
    args: &Value,
) -> Result<Value> {
    // Sessionless callers just see every brain ranked (nothing "attached").
    let attached = session.map(|s| s.brains.clone()).unwrap_or_default();
    let query = s(args, "query")
        .or_else(|| s(args, "task"))
        .unwrap_or_default()
        .to_lowercase();
    let terms: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();

    // Embed the query once (embed itself may still fail → Option).
    let query_vec: Option<Vec<f32>> = state.embedder.embed_query(&query).await.ok();
    let embedder_id = Some(state.embedder.id().clone());

    let mut out = Vec::new();
    for name in state.registry.list().await {
        if attached.contains(&name) {
            continue;
        }
        let brain = state.registry.get(&name).await?;
        let snap = brain.snapshot().await?;

        // Vocabulary overlap score (title + topics, as v0).
        let mut vocab = String::new();
        for r in snap.scan().await? {
            vocab.push_str(&r.topics.join(" "));
            vocab.push(' ');
            vocab.push_str(&r.title.to_lowercase());
            vocab.push(' ');
        }
        let hits = terms.iter().filter(|t| vocab.contains(*t)).count();
        let vocab_score = hits as f32 / terms.len().max(1) as f32;

        // Try centroid ranking if the query is embedded and the manifest's
        // centroid was produced by the same encoder (§5.1 geometry guard).
        let manifest = read_manifest(&brain.dir);
        let (score, ranking_signal) = match (&query_vec, &embedder_id, &manifest) {
            (Some(qv), Some(eid), Some(m))
                if m.centroid.is_some() && m.encoder.as_ref() == Some(eid) =>
            {
                let centroid_score = cosine(qv, m.centroid.as_deref().unwrap());
                (0.7 * centroid_score + 0.3 * vocab_score, "centroid")
            }
            _ => (vocab_score, "vocab"),
        };

        if score > 0.0 || hits > 0 {
            let why = match ranking_signal {
                "centroid" => format!(
                    "centroid similarity {score:.3} (0.7×centroid + 0.3×vocab; {hits}/{} vocab terms)",
                    terms.len()
                ),
                _ => format!("{hits}/{} query terms match this region's vocabulary", terms.len()),
            };
            out.push(json!({
                "brain": name,
                "why": why,
                "score": score,
                "ranking_signal": ranking_signal,
            }));
        }
    }
    out.sort_by(|a, b| {
        b["score"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["score"].as_f64().unwrap_or(0.0))
    });
    Ok(json!({"suggestions": out}))
}

async fn find_record(
    state: &Arc<AppState>,
    brains: &[String],
    id: RecordId,
) -> Result<(Arc<brain_core::brain::Brain>, Record)> {
    for name in brains {
        let brain = state.registry.get(name).await?;
        if let Some(r) = brain.get(id).await? {
            return Ok((brain, r));
        }
    }
    Err(BrainError::RecordNotFound(id))
}

/// Resolve a mutating handler's `id` argument to its brain and record,
/// holding the brain's handler mutation lock. Every read-modify-write
/// handler goes through this: the brain's own writer lock covers only
/// journal+commit, so without the handler-level lock two concurrent
/// mutations of one record (a patch racing a feedback, say) silently lose
/// the first acknowledged write. The record is re-read AFTER the lock so
/// the mutation starts from committed state.
async fn resolve_record_locked(
    state: &Arc<AppState>,
    session: Option<&Session>,
    args: &Value,
) -> Result<(
    Arc<brain_core::brain::Brain>,
    Record,
    tokio::sync::OwnedMutexGuard<()>,
)> {
    let (prefix, id) =
        split_ref(&s(args, "id").ok_or_else(|| BrainError::InvalidConfig("id required".into()))?)?;
    let (brain, _) = find_record(state, &scope_brains(prefix, session)?, id).await?;
    let guard = state.lock_brain(&brain.name).await;
    let record = brain.get(id).await?.ok_or(BrainError::RecordNotFound(id))?;
    Ok((brain, record, guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drift guard: every kind the refusal message advertises must actually
    /// parse (mcp.rs's kind_schema() enum mirrors the same list).
    #[test]
    fn advertised_kind_names_all_parse() {
        for name in KIND_NAMES.split(", ") {
            parse_kind(name).unwrap_or_else(|e| panic!("advertised kind {name:?} rejected: {e}"));
        }
    }
}
