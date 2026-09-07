//! The wire verbs (DESIGN-v1 §8). Every args struct is
//! `deny_unknown_fields`: an unknown key is refused loudly, never
//! silently ignored (§1 loud refusals).

use std::sync::Arc;

use brain_core::chunk::{chunk, est_tokens, Chunk, ContentType, DEFAULT_MAX_TOKENS};
use brain_core::record::Kind;
use brain_embed::store_search::{
    colbert_to_f16_bytes, think_stores, StorePartition, StoreThinkArgs,
};
use brain_store::knowledge::now_ts;
use brain_store::{
    validate_brain_name, ChunkRow, ItemFilter, ItemUpdate, RecordRow, Scope, StoreError,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::{AppState, OpenBrain, Session};

/// Tool-level errors surface as MCP `isError` results with a `reason`.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0}")]
    Refused(String),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("embed error: {0}")]
    Embed(#[from] brain_embed::EmbedError),
}

pub type Result<T, E = ToolError> = std::result::Result<T, E>;

fn refuse(msg: impl Into<String>) -> ToolError {
    ToolError::Refused(msg.into())
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| refuse(format!("invalid arguments: {e}")))
}

/// `brain:entity_id` — the v1 ref shape.
fn parse_ref(r: &str) -> Result<(String, String)> {
    let (brain, entity) = r
        .split_once(':')
        .ok_or_else(|| refuse(format!("invalid ref {r:?}: expected brain:entity_id")))?;
    validate_brain_name(brain)?;
    Ok((brain.to_string(), entity.to_string()))
}

fn parse_kind(kind: &str) -> Result<Kind> {
    serde_json::from_value::<Kind>(Value::String(kind.to_string())).map_err(|_| {
        refuse(format!(
            "unknown kind {kind:?}: expected fact | procedure | insight | decision | metric | episode | source | skill | persona"
        ))
    })
}

fn check_tier(tier: &str) -> Result<()> {
    match tier {
        "seed" | "learned" => Ok(()),
        other => Err(refuse(format!(
            "unknown tier {other:?}: expected seed | learned"
        ))),
    }
}

/// Evidence is TYPED (§3.3): malformed entries refuse loudly rather than
/// silently counting as grounding.
fn parse_evidence(v: &Option<Value>) -> Result<Vec<brain_core::record::Evidence>> {
    match v {
        None => Ok(vec![]),
        Some(val) => serde_json::from_value(val.clone())
            .map_err(|e| refuse(format!("invalid evidence: {e}"))),
    }
}

/// The kind's evidence contract is satisfied by any one entry of an
/// allowed type; an empty contract never flags.
fn evidence_unmet(kind: Kind, evidence: &[brain_core::record::Evidence]) -> bool {
    let contract = kind.semantics().evidence_contract;
    !contract.is_empty() && !evidence.iter().any(|e| contract.contains(&e.etype))
}

fn origin_json(state: &AppState, session_id: &str) -> String {
    json!({ "host": state.hostname, "session": session_id, "actor": "agent" }).to_string()
}

/// The retrieval window floor for one attached brain: attach override wins
/// over the manifest default; pinned brains and `None` mean unbounded.
fn window_floor(
    manifest_pinned: bool,
    manifest_days: Option<u32>,
    attach_override: Option<Option<u32>>,
) -> Option<String> {
    if manifest_pinned {
        return None;
    }
    let days = match attach_override {
        Some(o) => o,
        None => manifest_days,
    }?;
    Some(
        (chrono::Utc::now() - chrono::Duration::days(days as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
    )
}

/// Resolve the session's (or explicit) brain set into open handles with
/// their window floors.
async fn resolve_read_set(
    state: &AppState,
    session: &Session,
    explicit: Option<&[String]>,
) -> Result<Vec<(String, Arc<OpenBrain>, Option<String>)>> {
    let set: Vec<(String, Option<Option<u32>>)> = match explicit {
        Some(names) if !names.is_empty() => names.iter().map(|n| (n.clone(), None)).collect(),
        _ => session.brains.clone(),
    };
    if set.is_empty() {
        return Err(refuse(
            "no brains attached and none named: call attach first or pass brains explicitly",
        ));
    }
    let mut out = Vec::with_capacity(set.len());
    for (name, over) in set {
        validate_brain_name(&name)?;
        let brain = state.brain(&name).await?;
        let m = brain.partition.manifest()?;
        let floor = window_floor(m.pinned, m.default_window_days, over);
        out.push((name, brain, floor));
    }
    Ok(out)
}

// ── attach / detach / discover / delete ─────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachArgs {
    #[serde(default)]
    brains: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    auto: bool,
    /// Per-attach window override in days; 0 = unbounded.
    #[serde(default)]
    window: Option<u32>,
    #[serde(default)]
    create: bool,
    #[serde(default)]
    write: Option<String>,
}

/// `.braind/brain.toml` marker: maps a repo to its project brain (§2).
fn discover_cwd_brain(cwd: &str) -> Option<String> {
    let mut dir = std::path::PathBuf::from(cwd);
    loop {
        let marker = dir.join(".braind/brain.toml");
        if let Ok(text) = std::fs::read_to_string(&marker) {
            let parsed: toml::Value = toml::from_str(&text).ok()?;
            return parsed
                .get("brain")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
        }
        if !dir.pop() {
            return None;
        }
    }
}

pub async fn attach(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: AttachArgs = parse_args(args)?;
    let mut names: Vec<String> = a.brains.clone();
    let mut cwd_brain = None;
    if a.auto {
        if let Some(cwd) = &a.cwd {
            cwd_brain = discover_cwd_brain(cwd);
            if let Some(b) = &cwd_brain {
                if !names.contains(b) {
                    names.push(b.clone());
                }
            }
        }
    }
    if names.is_empty() {
        return Err(refuse(
            "nothing to attach: name brains, or pass auto with a cwd that has a .braind/brain.toml marker",
        ));
    }
    let override_days = a.window.map(|w| if w == 0 { None } else { Some(w) });
    for name in &names {
        validate_brain_name(name)?;
    }
    let write_target_refusal = |w: &str| {
        refuse(format!(
            "write target {w:?} is not attached to this session"
        ))
    };

    // The write target is validated against the PROSPECTIVE union of prior
    // and new attachments BEFORE anything is opened, created, or attached:
    // a refusal must leave the session exactly as it found it.
    if let Some(w) = &a.write {
        validate_brain_name(w)?;
        let current = state.session(session_id);
        if !names.contains(w) && !current.brains.iter().any(|(b, _)| b == w) {
            return Err(write_target_refusal(w));
        }
    }

    for name in &names {
        match state.brain(name).await {
            Ok(_) => {}
            Err(StoreError::NotAPartition(_)) | Err(StoreError::BrainNotFound(_)) if a.create => {
                state.create_brain(name, Scope::Project, "", None).await?;
            }
            Err(e) => return Err(e.into()),
        }
    }

    // ONE session update: attachments and the write target land together.
    // Explicit `write` wins; the auto-attach cwd default is conditional on
    // the write target being unset AT THIS INSTANT — deciding it from an
    // earlier snapshot let a concurrent explicit choice be clobbered.
    let mut union_ok = true;
    let session = state.update_session(session_id, |s| {
        for name in &names {
            if !s.brains.iter().any(|(b, _)| b == name) {
                s.brains.push((name.clone(), override_days));
            } else if override_days.is_some() {
                for entry in s.brains.iter_mut().filter(|(b, _)| b == name) {
                    entry.1 = override_days;
                }
            }
        }
        match (&a.write, &cwd_brain) {
            (Some(w), _) => {
                // Re-checked under the session lock: a detach racing in
                // between the pre-check and here must not slip through.
                if s.brains.iter().any(|(b, _)| b == w) {
                    s.write_target = Some(w.clone());
                } else {
                    union_ok = false;
                }
            }
            (None, Some(b)) if s.write_target.is_none() => s.write_target = Some(b.clone()),
            _ => {}
        }
    });
    if !union_ok {
        return Err(write_target_refusal(a.write.as_deref().unwrap_or_default()));
    }

    Ok(json!({
        "attached": session.brains.iter().map(|(b, _)| b.clone()).collect::<Vec<_>>(),
        "write": session.write_target,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetachArgs {
    brains: Vec<String>,
}

pub async fn detach(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: DetachArgs = parse_args(args)?;
    let session = state.update_session(session_id, |s| {
        s.brains.retain(|(b, _)| !a.brains.contains(b));
        if let Some(w) = &s.write_target {
            if a.brains.contains(w) {
                s.write_target = None;
            }
        }
    });
    Ok(json!({
        "attached": session.brains.iter().map(|(b, _)| b.clone()).collect::<Vec<_>>(),
        "write": session.write_target,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    rescan: bool,
}

pub async fn discover(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: DiscoverArgs = parse_args(args)?;
    if a.rescan {
        let report = state.catalog.rescan(&state.home.brains_dir())?;
        if !report.skipped.is_empty() {
            tracing::warn!(skipped = ?report.skipped, "rescan skipped unopenable partitions");
        }
    }
    let needle = a.query.map(|q| q.to_lowercase());
    let brains: Vec<Value> = state
        .catalog
        .list()?
        .into_iter()
        .filter(|b| {
            needle.as_ref().is_none_or(|q| {
                b.name.to_lowercase().contains(q) || b.description.to_lowercase().contains(q)
            })
        })
        .map(|b| {
            json!({
                "name": b.name,
                "description": b.description,
                "scope": b.scope,
                "parent": b.parent,
                "pinned": b.pinned,
                "model": b.model,
                "records": b.record_count,
                "items": b.item_count,
            })
        })
        .collect();
    Ok(json!({ "brains": brains }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    brain: String,
    confirm: String,
}

pub async fn delete(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: DeleteArgs = parse_args(args)?;
    validate_brain_name(&a.brain)?;
    if a.confirm != a.brain {
        return Err(refuse(format!(
            "delete refused: confirm must echo the brain name {:?} exactly",
            a.brain
        )));
    }
    state.delete_brain(&a.brain).await?;
    Ok(json!({ "deleted": a.brain }))
}

// ── think (search mode + ref/expand mode) ───────────────────────────────

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ThinkFilter {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    min_confidence: Option<f32>,
    /// Window override in days for THIS query; 0 = unbounded.
    #[serde(default)]
    window: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThinkArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    view: Option<String>,
    #[serde(default)]
    n: Option<usize>,
    #[serde(default)]
    brains: Vec<String>,
    #[serde(default)]
    filter: ThinkFilter,
    #[serde(default)]
    budget_tokens: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    focus: Option<String>,
}

pub async fn think(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: ThinkArgs = parse_args(args)?;
    match (&a.query, &a.r#ref) {
        (Some(_), Some(_)) => Err(refuse("pass query OR ref, not both")),
        (None, None) => Err(refuse("pass query (search) or ref (expand)")),
        (Some(_), None) => think_search(state, session_id, a).await,
        (None, Some(_)) => think_expand(state, session_id, a).await,
    }
}

async fn think_search(state: &AppState, session_id: &str, a: ThinkArgs) -> Result<Value> {
    if a.n == Some(0) {
        // n=0 would emit an empty page with a non-advancing cursor — an
        // agent paging "until !truncated" would spin forever.
        return Err(refuse("n must be >= 1"));
    }
    if let Some(k) = &a.filter.kind {
        parse_kind(k)?;
    }
    let session = state.session(session_id);
    let set = resolve_read_set(state, &session, Some(&a.brains)).await?;

    let query_override = a.filter.window.map(|w| if w == 0 { None } else { Some(w) });
    let stores: Vec<StorePartition<'_>> = set
        .iter()
        .map(|(name, brain, floor)| {
            let floor = match query_override {
                Some(o) => {
                    let m = brain.partition.manifest();
                    match m {
                        Ok(m) if !m.pinned => window_floor(false, None, Some(o)),
                        _ => floor.clone(),
                    }
                }
                None => floor.clone(),
            };
            StorePartition {
                brain: name.clone(),
                partition: &brain.partition,
                knowledge: &brain.knowledge,
                window_floor: floor,
            }
        })
        .collect();

    let resp = think_stores(
        &stores,
        state.embedder.as_ref(),
        state.encoder.as_ref(),
        &StoreThinkArgs {
            query: a.query.unwrap_or_default(),
            n: a.n,
            kind: a.filter.kind.clone(),
            topics: a.filter.topics.clone(),
            tags: a.filter.tags.clone(),
            min_confidence: a.filter.min_confidence,
            budget_tokens: a.budget_tokens,
            offset: a.offset,
            focus_brain: a.focus.clone(),
        },
    )
    .await?;
    serde_json::to_value(&resp).map_err(|e| refuse(e.to_string()))
}

async fn think_expand(state: &AppState, _session_id: &str, a: ThinkArgs) -> Result<Value> {
    let r = a.r#ref.as_deref().unwrap_or_default();
    let (brain_name, entity) = parse_ref(r)?;
    let brain = state.brain(&brain_name).await?;
    let shadow = brain
        .partition
        .resolve(&entity)?
        .ok_or_else(|| refuse(format!("no record {entity:?} in brain {brain_name:?}")))?;
    let view = a.view.as_deref().unwrap_or("record");
    match view {
        "record" | "evidence" => {
            let rows = brain
                .knowledge
                .fetch_records(std::slice::from_ref(&shadow.current_version_id))
                .await?;
            let rec = rows
                .first()
                .ok_or_else(|| refuse(format!("version {} vanished", shadow.current_version_id)))?;
            let mut out = json!({
                "ref": format!("{brain_name}:{}", rec.entity_id),
                "title": rec.title,
                "kind": rec.kind,
                "tier": rec.tier,
                "topics": rec.topics,
                "tags": rec.tags,
                "confidence": rec.confidence,
                "needs_evidence": rec.needs_evidence,
                "rev": rec.rev,
                "created_at": rec.created_at,
                "tombstoned": shadow.tombstoned,
                "links": rec.links,
            });
            if view == "record" {
                out["body"] = json!(rec.body);
            }
            out["evidence"] = serde_json::from_str(&rec.evidence).unwrap_or(Value::Array(vec![]));
            Ok(out)
        }
        "chain" => {
            // Full version history from the append-only records table.
            let mut versions: Vec<Value> = brain
                .knowledge
                .scan_version_meta()
                .await?
                .into_iter()
                .filter(|m| m.entity_id == entity)
                .map(|m| {
                    json!({
                        "version_id": m.version_id,
                        "rev": m.rev,
                        "tombstone": m.tombstone,
                    })
                })
                .collect();
            versions.sort_by_key(|v| v["rev"].as_i64().unwrap_or(0));
            Ok(json!({
                "ref": format!("{brain_name}:{entity}"),
                "current_rev": shadow.current_rev,
                "versions": versions,
            }))
        }
        other => Err(refuse(format!(
            "unknown view {other:?}: expected record | evidence | chain"
        ))),
    }
}

// ── learn / relearn / forget ────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LearnArgs {
    #[serde(default)]
    brain: Option<String>,
    title: String,
    body: String,
    kind: String,
    #[serde(default)]
    topics: Vec<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    evidence: Option<Value>,
    #[serde(default)]
    links: Vec<(String, String)>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    tier: Option<String>,
}

/// One embedded chunk ready for a ChunkRow: (chunk, dense-or-None, f16
/// colbert bytes, token count).
type EmbeddedChunk = (Chunk, Option<Vec<f32>>, Vec<u8>, i32);

/// Chunk + embed one record body with the §5 isolation semantics: batch
/// first, per-text retry, empty vector + warn — one unembeddable record
/// must never brick the brain.
async fn embed_chunks(
    state: &AppState,
    title: &str,
    body: &str,
    kind: Kind,
) -> Result<Vec<EmbeddedChunk>> {
    let pieces: Vec<Chunk> = if kind == Kind::Source || est_tokens(body) > DEFAULT_MAX_TOKENS {
        chunk(body, ContentType::Markdown, DEFAULT_MAX_TOKENS)
    } else {
        vec![Chunk {
            index: 0,
            breadcrumb: String::new(),
            text: body.to_string(),
        }]
    };
    let texts: Vec<String> = pieces
        .iter()
        .map(|c| brain_embed::retrieval::embed_text(title, &c.text))
        .collect();

    let dense = match state.embedder.embed_docs(&texts).await {
        Ok(d) => d.into_iter().map(Some).collect::<Vec<_>>(),
        Err(batch_err) => {
            tracing::warn!(error = %batch_err, "batch embed failed; retrying per-text");
            let mut out = Vec::with_capacity(texts.len());
            for t in &texts {
                match state.embedder.embed_docs(std::slice::from_ref(t)).await {
                    Ok(mut d) => out.push(Some(d.remove(0))),
                    Err(e) => {
                        tracing::warn!(error = %e, "text unembeddable; storing without dense");
                        out.push(None);
                    }
                }
            }
            out
        }
    };
    let mats = match state.encoder.encode_docs(&texts).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(error = %e, "colbert encode failed; storing empty matrices");
            texts
                .iter()
                .map(|_| brain_embed::TokenMatrix {
                    dim: 0,
                    data: vec![],
                })
                .collect()
        }
    };

    Ok(pieces
        .into_iter()
        .zip(dense)
        .zip(mats)
        .map(|((c, d), m)| {
            let tokens = m.tokens() as i32;
            (c, d, colbert_to_f16_bytes(&m), tokens)
        })
        .collect())
}

async fn write_target(
    state: &AppState,
    session: &Session,
    explicit: Option<&str>,
) -> Result<(String, Arc<OpenBrain>)> {
    let name = explicit
        .map(|s| s.to_string())
        .or_else(|| session.write_target.clone())
        .ok_or_else(|| {
            refuse("no write target: pass brain explicitly or bind one at attach (write: ...)")
        })?;
    validate_brain_name(&name)?;
    Ok((name.clone(), state.brain(&name).await?))
}

async fn title_is_taken(brain: &OpenBrain, title: &str) -> Result<bool> {
    // Titles are dup-gated against CURRENT versions only (§8): a version
    // that carried the title but was since revised away does not block.
    for (entity, version) in brain.knowledge.find_by_title(title).await? {
        if let Some(s) = brain.partition.resolve(&entity)? {
            if !s.tombstoned && s.current_version_id == version {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub async fn learn(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: LearnArgs = parse_args(args)?;
    let kind = parse_kind(&a.kind)?;
    let tier = a.tier.as_deref().unwrap_or("learned");
    check_tier(tier)?;
    let session = state.session(session_id);
    let (brain_name, brain) = write_target(state, &session, a.brain.as_deref()).await?;
    let evidence = parse_evidence(&a.evidence)?;

    // The title gate runs UNDER the write mutex: two concurrent learns
    // with the same title must serialize, not both pass.
    let _guard = brain.write_lock().await;
    if title_is_taken(&brain, &a.title).await? {
        return Err(refuse(format!(
            "a current record titled {:?} already exists in {brain_name:?} — relearn it instead",
            a.title
        )));
    }

    let embedded = embed_chunks(state, &a.title, &a.body, kind).await?;
    let entity_id = ulid::Ulid::new().to_string();
    let version_id = ulid::Ulid::new().to_string();
    let record = RecordRow {
        entity_id: entity_id.clone(),
        version_id: version_id.clone(),
        rev: 0,
        created_at: now_ts(),
        kind: a.kind.clone(),
        tier: tier.to_string(),
        title: a.title.clone(),
        body: a.body.clone(),
        topics: a.topics.clone(),
        tags: a.tags.clone(),
        confidence: a.confidence.unwrap_or(0.7).clamp(0.0, 1.0),
        needs_evidence: evidence_unmet(kind, &evidence),
        evidence: serde_json::to_string(&evidence).map_err(|e| refuse(e.to_string()))?,
        links: a.links.clone(),
        origin: origin_json(state, session_id),
        tombstone: false,
        reason: None,
    };
    let chunks = build_chunk_rows(&record, embedded);
    let meta = brain_store::publish(&brain.partition, &brain.knowledge, record, chunks).await?;
    Ok(json!({
        "ref": format!("{brain_name}:{entity_id}"),
        "rev": meta.rev,
        "version_id": version_id,
    }))
}

fn build_chunk_rows(record: &RecordRow, embedded: Vec<EmbeddedChunk>) -> Vec<ChunkRow> {
    embedded
        .into_iter()
        .map(|(c, dense, colbert, colbert_tokens)| ChunkRow {
            version_id: record.version_id.clone(),
            entity_id: record.entity_id.clone(),
            chunk_index: c.index as i32,
            breadcrumb: c.breadcrumb,
            text: c.text,
            dense,
            colbert,
            colbert_tokens,
            created_at: record.created_at.clone(),
            tier: record.tier.clone(),
            kind: record.kind.clone(),
            topics: vec![], // publish owns denormalization
            tags: vec![],
            confidence: record.confidence,
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelearnChanges {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    topics: Option<Vec<String>>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    confidence: Option<f32>,
    #[serde(default)]
    evidence: Option<Value>,
    #[serde(default)]
    links: Option<Vec<(String, String)>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelearnArgs {
    r#ref: String,
    #[serde(default)]
    changes: Option<RelearnChanges>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    outcome: Option<String>,
}

pub async fn relearn(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: RelearnArgs = parse_args(args)?;
    let (brain_name, entity) = parse_ref(&a.r#ref)?;
    let brain = state.brain(&brain_name).await?;

    match (&a.changes, &a.outcome) {
        (Some(_), Some(_)) => Err(refuse(
            "pass changes (revision) OR outcome (feedback), not both",
        )),
        (None, None) => Err(refuse("pass changes (revision) or outcome (feedback)")),
        (None, Some(outcome)) => {
            let outcome: brain_store::Outcome = outcome.parse()?;
            // Feedback targets a live entity; resolve to refuse dangling refs.
            brain
                .partition
                .resolve(&entity)?
                .filter(|s| !s.tombstoned)
                .ok_or_else(|| refuse(format!("no live record {entity:?} in {brain_name:?}")))?;
            brain.partition.record_feedback(
                &entity,
                outcome,
                &origin_json(state, session_id),
                None,
            )?;
            Ok(json!({ "ref": a.r#ref, "outcome": outcome.to_string() }))
        }
        (Some(changes), None) => {
            let reason = a
                .reason
                .as_deref()
                .filter(|r| !r.trim().is_empty())
                .ok_or_else(|| refuse("a revision requires a reason"))?;
            // Lock BEFORE reading the current version: overlapping
            // revisions (or a forget) must serialize, or the later
            // publication silently discards the earlier one — v0's
            // find->mutate->apply lesson, kept.
            let _guard = brain.write_lock().await;
            let shadow = brain
                .partition
                .resolve(&entity)?
                .filter(|s| !s.tombstoned)
                .ok_or_else(|| refuse(format!("no live record {entity:?} in {brain_name:?}")))?;
            let rows = brain
                .knowledge
                .fetch_records(std::slice::from_ref(&shadow.current_version_id))
                .await?;
            let current = rows
                .first()
                .ok_or_else(|| refuse(format!("version {} vanished", shadow.current_version_id)))?;

            let mut next = current.clone();
            next.version_id = ulid::Ulid::new().to_string();
            next.created_at = now_ts();
            next.origin = origin_json(state, session_id);
            next.reason = Some(reason.to_string());
            if let Some(t) = &changes.title {
                // A rename is a new current title: same dup-gate as learn.
                if t != &current.title && title_is_taken(&brain, t).await? {
                    return Err(refuse(format!(
                        "a current record titled {t:?} already exists in {brain_name:?}"
                    )));
                }
                next.title = t.clone();
            }
            if let Some(b) = &changes.body {
                next.body = b.clone();
            }
            if let Some(t) = &changes.topics {
                next.topics = t.clone();
            }
            if let Some(t) = &changes.tags {
                next.tags = t.clone();
            }
            if let Some(c) = changes.confidence {
                next.confidence = c.clamp(0.0, 1.0);
            }
            if let Some(e) = &changes.evidence {
                let typed = parse_evidence(&Some(e.clone()))?;
                next.evidence =
                    serde_json::to_string(&typed).map_err(|er| refuse(er.to_string()))?;
            }
            if let Some(l) = &changes.links {
                next.links = l.clone();
            }

            let kind = parse_kind(&next.kind)?;
            // needs_evidence is DERIVED: recompute it from the revision's
            // actual evidence, never copy it from the prior version. The
            // inherited evidence must PARSE — a stored blob that doesn't
            // is refused, not silently replaced with "no evidence" (which
            // would launder a malformed row into a clean-looking one).
            let typed: Vec<brain_core::record::Evidence> = serde_json::from_str(&next.evidence)
                .map_err(|e| {
                    refuse(format!(
                        "stored evidence on {} is malformed ({e}); pass changes.evidence to replace it",
                        a.r#ref
                    ))
                })?;
            next.needs_evidence = evidence_unmet(kind, &typed);
            let embedded = embed_chunks(state, &next.title, &next.body, kind).await?;
            let chunks = build_chunk_rows(&next, embedded);
            let meta =
                brain_store::publish(&brain.partition, &brain.knowledge, next, chunks).await?;
            Ok(json!({ "ref": a.r#ref, "rev": meta.rev }))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgetArgs {
    r#ref: String,
    reason: String,
    #[serde(default)]
    hard: bool,
}

pub async fn forget(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: ForgetArgs = parse_args(args)?;
    if a.reason.trim().is_empty() {
        return Err(refuse("forget requires a reason"));
    }
    let (brain_name, entity) = parse_ref(&a.r#ref)?;
    let brain = state.brain(&brain_name).await?;
    // Lock before resolve: a forget racing a relearn must serialize, or a
    // late revision could resurrect the entity after this tombstone.
    let _guard = brain.write_lock().await;
    let shadow = brain
        .partition
        .resolve(&entity)?
        .ok_or_else(|| refuse(format!("no record {entity:?} in {brain_name:?}")))?;
    if shadow.tombstoned {
        if a.hard {
            // Retry path: the soft half already landed (an earlier soft
            // forget, or a crash after publish lost the marker) — only
            // the durable hard intent is missing.
            brain.partition.mark_hard_forget(&entity)?;
            return Ok(json!({
                "ref": a.r#ref, "tombstoned": true, "hard": true, "already_tombstoned": true,
            }));
        }
        return Err(refuse(format!(
            "record {entity:?} in {brain_name:?} is already tombstoned"
        )));
    }
    let rows = brain
        .knowledge
        .fetch_records(std::slice::from_ref(&shadow.current_version_id))
        .await?;
    let current = rows
        .first()
        .ok_or_else(|| refuse(format!("version {} vanished", shadow.current_version_id)))?;

    let mut tomb = current.clone();
    tomb.version_id = ulid::Ulid::new().to_string();
    tomb.created_at = now_ts();
    tomb.origin = origin_json(state, session_id);
    tomb.tombstone = true;
    tomb.reason = Some(a.reason.clone());
    tomb.links = vec![];

    if a.hard {
        // Durable intent, marked BEFORE the tombstone publishes: a crash
        // between the two can only leave an intent on a live entity, which
        // heal rolls back (§4) — the reverse order could lose a hard
        // request the caller was told succeeded. Compaction performs the
        // physical drop and clears the marker.
        brain.partition.mark_hard_forget(&entity)?;
    }
    if let Err(e) = brain_store::publish(&brain.partition, &brain.knowledge, tomb, vec![]).await {
        if a.hard {
            if let Err(c) = brain.partition.clear_hard_forget(&entity) {
                tracing::warn!(error = %c, entity, "could not roll back hard-forget intent; heal will");
            }
        }
        return Err(e.into());
    }
    Ok(json!({ "ref": a.r#ref, "tombstoned": true, "hard": a.hard }))
}

// ── plan: the ledger, one verb (DESIGN-v1 §6, §8) ───────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanArgs {
    brain: String,
    op: String,
    #[serde(default)]
    item_type: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    priority: Option<i64>,
    #[serde(default)]
    requires: Vec<i64>,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    add_refs: Vec<(String, String)>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    expect_status: Option<String>,
    #[serde(default)]
    ready: Option<bool>,
}

fn require<T>(v: Option<T>, what: &str, op: &str) -> Result<T> {
    v.ok_or_else(|| refuse(format!("plan {op} requires {what}")))
}

/// Project one item, DEFERRING failure (§6): the SQL write is already
/// committed and authoritative; a projection that could not be built is
/// warned, flagged, and rebuilt by the hash-driven reconcile on the next
/// ledger write (or at open). Failing the call here would tell the caller
/// a committed write failed and invite a duplicate add.
async fn project_deferred(
    state: &AppState,
    brain: &OpenBrain,
    id: i64,
    description: &str,
) -> &'static str {
    match state
        .projector
        .project_item(&brain.knowledge, id, description)
        .await
    {
        Ok(()) => "current",
        Err(e) => {
            tracing::warn!(error = %e, item = id, "item projection failed; deferred to reconcile");
            brain.projection_dirty.mark();
            "deferred"
        }
    }
}

/// Under the write lock: if any projection is known stale, reconcile the
/// whole index against the rows before this write's own projection.
async fn reconcile_if_dirty(state: &AppState, brain: &OpenBrain) {
    if !brain.projection_dirty.is_set() {
        return;
    }
    match state
        .projector
        .reconcile(&brain.partition, &brain.knowledge)
        .await
    {
        Ok(n) => {
            tracing::info!(changed = n, "reconciled item projections");
            brain.projection_dirty.clear();
        }
        Err(e) => tracing::warn!(error = %e, "projection reconcile failed; still deferred"),
    }
}

fn with_projection(item: &brain_store::Item, projection: &str) -> Result<Value> {
    let mut v = serde_json::to_value(item).map_err(|e| refuse(e.to_string()))?;
    v["projection"] = json!(projection);
    Ok(v)
}

pub async fn plan(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: PlanArgs = parse_args(args)?;
    validate_brain_name(&a.brain)?;
    let brain = state.brain(&a.brain).await?;
    let actor = origin_json(state, session_id);
    match a.op.as_str() {
        "add" => {
            let item_type = require(a.item_type, "item_type", "add")?;
            let title = require(a.title, "title", "add")?;
            let description = a.description.unwrap_or_default();
            // Ledger mutation + projection are ONE unit under the brain's
            // write lock: interleaved writes could otherwise commit SQL in
            // one order and embeddings in another, leaving the index
            // holding an older description.
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let item = brain.partition.item_add(
                &brain_store::ledger::NewItem {
                    item_type,
                    title,
                    description: description.clone(),
                    priority: a.priority.unwrap_or(0),
                    requires: a.requires,
                    data: a.data.map(|d| d.to_string()),
                },
                &actor,
            )?;
            let projection = project_deferred(state, &brain, item.id, &description).await;
            with_projection(&item, projection)
        }
        "update" => {
            let id = require(a.id, "id", "update")?;
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            let (item, reproject) = brain.partition.item_update(
                id,
                &ItemUpdate {
                    status: a.status,
                    title: a.title,
                    description: a.description,
                    priority: a.priority,
                    data: a.data.map(|d| d.to_string()),
                    add_refs: a.add_refs,
                    note: a.note,
                    expect_status: a.expect_status,
                    actor,
                },
            )?;
            let projection = if reproject {
                project_deferred(state, &brain, item.id, &item.description).await
            } else {
                "unchanged"
            };
            with_projection(&item, projection)
        }
        "get" => {
            let id = require(a.id, "id", "get")?;
            let detail = brain.partition.item_get(id)?;
            Ok(serde_json::to_value(&detail).map_err(|e| refuse(e.to_string()))?)
        }
        "list" => {
            let items = brain.partition.item_list(&ItemFilter {
                item_type: a.item_type,
                status: a.status,
                ready: a.ready.unwrap_or(false),
            })?;
            Ok(json!({ "items": items }))
        }
        "link" => {
            let id = require(a.id, "id", "link")?;
            if a.requires.is_empty() {
                return Err(refuse("plan link requires a non-empty requires list"));
            }
            brain.partition.item_link(id, &a.requires)?;
            Ok(serde_json::to_value(&brain.partition.item_get(id)?)
                .map_err(|e| refuse(e.to_string()))?)
        }
        other => Err(refuse(format!(
            "unknown plan op {other:?}: expected add | update | get | list | link"
        ))),
    }
}
