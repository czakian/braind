//! learn / relearn / forget — the knowledge plane (DESIGN-v1 §8.2).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "learn",
            "Write a new record; brain defaults to the session write target; kind view also needs query.",
            LearnArgs,
            learn
        ),
        tool!(
            "relearn",
            "Revise a record (changes+reason) or report outcome used|misleading|stale; not both.",
            RelearnArgs,
            relearn
        ),
        tool!(
            "forget",
            "Tombstone a record; hard also records durable drop intent.",
            ForgetArgs,
            forget
        ),
    ]
}

// ── learn / relearn / forget ────────────────────────────────────────────

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LearnArgs {
    // Target brain; defaults to the session write target and refuses
    // when neither is set.
    #[serde(default)]
    /// Brain (default: session write target).
    brain: Option<String>,
    /// Unique among current records.
    title: String,
    /// Markdown body.
    body: String,
    /// fact | procedure | insight | decision | metric | episode | source | skill | persona | view
    kind: String,
    #[serde(default)]
    /// Taxonomy paths.
    topics: Vec<String>,
    #[serde(default)]
    /// Free-form tags.
    tags: Vec<String>,
    #[serde(default)]
    /// Typed evidence entries.
    evidence: Option<Vec<brain_core::record::Evidence>>,
    #[serde(default)]
    /// [rel, pointer] pairs (stored canonically).
    links: Vec<(String, String)>,
    #[serde(default)]
    /// Confidence in [0, 1].
    confidence: Option<f32>,
    #[serde(default)]
    /// seed | learned
    tier: Option<String>,
    // Data standards (§8.4): strict refuses an unmet evidence contract
    // instead of flagging needs_evidence.
    #[serde(default)]
    /// Refuse (not flag) unmet evidence contracts.
    strict: Option<bool>,
    // kind view only (required there): one SELECT run live at think;
    // it must run when learned.
    #[serde(default)]
    /// kind view only: live SELECT descriptor.
    query: Option<brain_core::ViewQuery>,
}

/// A view record carries a query and nothing else does (§8.3).
fn check_view_query(kind: Kind, query: Option<&brain_core::ViewQuery>) -> Result<()> {
    match (kind == Kind::View, query.is_some()) {
        (true, false) => Err(refuse(
            "kind view requires query: {sql, params?, brain?} — the SELECT the descriptor runs",
        )),
        (false, true) => Err(refuse(format!(
            "query belongs to kind view, not {kind:?} (a record cannot carry a query)"
        ))),
        _ => Ok(()),
    }
}

/// One embedded chunk ready for a ChunkRow: (chunk, dense-or-None,
/// optional f16 colbert bytes, token count).
pub(crate) type EmbeddedChunk = (Chunk, Option<Vec<f32>>, Option<Vec<u8>>, i32);

/// The pure chunking branch shared by `embed_chunks` and dry-run
/// counting: source/oversize bodies go through the markdown chunker,
/// everything else is one headingless chunk.
pub(crate) fn chunk_body(body: &str, kind: Kind) -> Vec<Chunk> {
    if kind == Kind::Source || est_tokens(body) > DEFAULT_MAX_TOKENS {
        chunk(body, ContentType::Markdown, DEFAULT_MAX_TOKENS)
    } else {
        vec![Chunk {
            index: 0,
            breadcrumb: String::new(),
            text: body.to_string(),
        }]
    }
}

/// Chunk + embed one record body with the §5 isolation semantics: batch
/// first, per-text retry, empty vector + warn — one unembeddable record
/// must never brick the brain.
pub(crate) async fn embed_chunks(
    state: &AppState,
    title: &str,
    body: &str,
    kind: Kind,
) -> Result<Vec<EmbeddedChunk>> {
    let pieces = chunk_body(body, kind);
    let texts: Vec<String> = pieces
        .iter()
        .map(|c| brain_embed::embed_text_current(title, &c.breadcrumb, &c.text))
        .collect();

    // The ONE write-time embedding path (batch → per-text → None): a
    // missing dense vector skips the chunk in stage 1; a missing matrix
    // (§9) reranks neutrally.
    let embedded = embed_texts(state.embedder.as_ref(), state.encoder.as_ref(), &texts).await;
    Ok(pieces
        .into_iter()
        .zip(embedded)
        .map(|(c, e)| (c, e.dense, e.colbert, e.colbert_tokens))
        .collect())
}

async fn write_target(
    state: &AppState,
    session: &Session,
    explicit: Option<&str>,
) -> Result<(BrainName, Arc<OpenBrain>)> {
    let name = match explicit {
        Some(s) => parse_name(state, s)?,
        None => session.write_target.clone().ok_or_else(|| {
            refuse("no write target: pass brain explicitly or bind one at attach (write: ...)")
        })?,
    };
    Ok((name.clone(), state.brain(&name).await?))
}

/// The entity whose CURRENT version carries `title`, if any: titles are
/// dup-gated against current versions only (§8) — a version that carried
/// the title but was since revised away does not block.
pub(super) async fn title_holder(brain: &OpenBrain, title: &str) -> Result<Option<String>> {
    for (entity, version) in brain.knowledge.find_by_title(title).await? {
        if let Some(s) = brain.partition.resolve(&entity)? {
            if !s.tombstoned && s.current_version_id == version {
                return Ok(Some(entity));
            }
        }
    }
    Ok(None)
}

/// The duplicate-title refusal names the record that holds the title, so
/// the caller can relearn it without searching for it (`(ref: …)` is a
/// stable shape: `corpus import --update` reads it).
pub(super) fn title_taken(title: &str, brain: &BrainName, entity: &str) -> ToolError {
    refuse(format!(
        "a current record titled {title:?} already exists in {brain:?} (ref: {}) — relearn it instead",
        record_ref(brain, entity)
    ))
}

pub async fn learn(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: LearnArgs = parse_args(args)?;
    let kind = parse_kind(&a.kind)?;
    check_view_query(kind, a.query.as_ref())?;
    let tier = a.tier.as_deref().unwrap_or("learned");
    check_tier(tier)?;
    let session = state.session(session_id);
    let (brain_name, brain) = write_target(state, &session, a.brain.as_deref()).await?;
    let mut evidence = a.evidence.clone().unwrap_or_default();
    // The pure standards (cap, contract, pointer shape) refuse before any
    // waiting; citation RESOLUTION waits for the lock below.
    let verdict = check_standards(kind, &a.body, &evidence, a.strict.unwrap_or(false))?;
    let links = canonical_links(state, &a.links)?;
    let query = match &a.query {
        Some(q) => Some(super::descriptors::stored_view_query(state, &brain_name, q).await?),
        None => None,
    };

    // The title gate runs UNDER the write mutex: two concurrent learns
    // with the same title must serialize, not both pass.
    let _guard = brain.write_lock().await;
    if let Some(holder) = title_holder(&brain, &a.title).await? {
        return Err(title_taken(&a.title, &brain_name, &holder));
    }
    // Citations resolve INSIDE the critical section: a forget of a cited
    // same-brain record serializes against this write, so a citation that
    // passed is still live when the version publishes.
    resolve_record_evidence(state, &mut evidence, &verdict.record_pointers).await?;

    let entity_id = ulid::Ulid::new().to_string();
    let (rev, version_id) = publish_new_record(
        state,
        session_id,
        &session,
        &brain,
        NewRecord {
            entity_id: entity_id.clone(),
            title: a.title.clone(),
            body: a.body.clone(),
            kind,
            kind_name: a.kind.clone(),
            tier: tier.to_string(),
            topics: a.topics.clone(),
            tags: a.tags.clone(),
            confidence: a.confidence.unwrap_or(0.7).clamp(0.0, 1.0),
            needs_evidence: verdict.needs_evidence,
            evidence,
            links,
            query,
        },
    )
    .await?;
    Ok(json!({
        "ref": record_ref(&brain_name, &entity_id),
        "rev": rev,
        "version_id": version_id,
    }))
}

/// Everything a brand-new record (version 1 of a new entity) is,
/// minus the ids and stamps the publish itself derives. The one
/// construction shared by the `learn` verb and pin-as-decision
/// (M2): callers own their gates (title, standards, citation
/// resolution, and — for a pin — the pre-minted `entity_id` already
/// paired in `bus_pins`), this fn owns chunk/embed/publish and
/// nothing else, so the two paths can never drift.
pub(crate) struct NewRecord {
    pub entity_id: String,
    pub title: String,
    pub body: String,
    pub kind: Kind,
    pub kind_name: String,
    pub tier: String,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub confidence: f32,
    pub needs_evidence: bool,
    pub evidence: Vec<brain_core::record::Evidence>,
    pub links: Vec<(String, String)>,
    pub query: Option<String>,
}

/// Publish one [`NewRecord`] into `brain`: embed, build the row +
/// chunk rows, `brain_store::publish`. Returns `(rev, version_id)`.
/// The caller holds the brain's write lock and passes ONE
/// request-time session snapshot: the origin stamp is THAT writer,
/// never a re-read after the lock / embedding, where an expiry or
/// refresh could have lost or swapped the writer.
pub(crate) async fn publish_new_record(
    state: &AppState,
    session_id: &str,
    session: &Session,
    brain: &OpenBrain,
    new: NewRecord,
) -> Result<(i64, String)> {
    let embedded = embed_chunks(state, &new.title, &new.body, new.kind).await?;
    let version_id = ulid::Ulid::new().to_string();
    let record = RecordRow {
        entity_id: new.entity_id,
        version_id: version_id.clone(),
        rev: 0,
        created_at: now_ts(),
        kind: new.kind_name,
        tier: new.tier,
        title: new.title,
        body: new.body,
        topics: new.topics,
        tags: new.tags,
        confidence: new.confidence,
        needs_evidence: new.needs_evidence,
        evidence: serde_json::to_string(&new.evidence).map_err(|e| refuse(e.to_string()))?,
        links: new.links,
        origin: origin_json(state, session_id, session),
        tombstone: false,
        reason: None,
        query: new.query,
    };
    let chunks = build_chunk_rows(&record, embedded);
    let meta = brain_store::publish(&brain.partition, &brain.knowledge, record, chunks).await?;
    Ok((meta.rev, version_id))
}

pub(crate) fn build_chunk_rows(record: &RecordRow, embedded: Vec<EmbeddedChunk>) -> Vec<ChunkRow> {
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

#[derive(Deserialize, JsonSchema)]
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
    /// Evidence (replaces inherited).
    evidence: Option<Vec<brain_core::record::Evidence>>,
    #[serde(default)]
    /// [rel, pointer] pairs (stored canonically).
    links: Option<Vec<(String, String)>>,
    #[serde(default)]
    /// View records only: replacement query.
    query: Option<brain_core::ViewQuery>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RelearnArgs {
    /// brain:entity pointer.
    r#ref: String,
    #[serde(default)]
    /// A revision (with reason).
    changes: Option<RelearnChanges>,
    #[serde(default)]
    /// Why (required with changes).
    reason: Option<String>,
    #[serde(default)]
    /// used | misleading | stale (feedback, not a revision).
    outcome: Option<String>,
    // Data standards (§8.4): strict refuses an unmet evidence contract
    // on the revision instead of flagging it.
    #[serde(default)]
    /// Refuse (not flag) unmet evidence contracts.
    strict: Option<bool>,
}

pub async fn relearn(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: RelearnArgs = parse_args(args)?;
    // One request-time snapshot, taken before the brain open, the write
    // lock, and embedding: both the revision origin and the feedback
    // actor stamp THIS writer, even if the session expires or refreshes
    // while the write waits.
    let session = state.session(session_id);
    let Pointer::Record {
        brain: brain_name,
        entity,
    } = parse_ref(state, &a.r#ref)?
    else {
        return Err(refuse("relearn takes a record ref (brain:entity)"));
    };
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
                &origin_json(state, session_id, &session),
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
            next.origin = origin_json(state, session_id, &session);
            next.reason = Some(reason.to_string());
            if let Some(t) = &changes.title {
                // A rename is a new current title: same dup-gate as learn.
                if t != &current.title {
                    if let Some(holder) = title_holder(&brain, t).await? {
                        return Err(title_taken(t, &brain_name, &holder));
                    }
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
                next.evidence = serde_json::to_string(e).map_err(|er| refuse(er.to_string()))?;
            }
            if let Some(l) = &changes.links {
                next.links = canonical_links(state, l)?;
            }

            let kind = parse_kind(&next.kind)?;
            if let Some(q) = &changes.query {
                check_view_query(kind, Some(q))?;
                next.query =
                    Some(super::descriptors::stored_view_query(state, &brain_name, q).await?);
            } else if kind == Kind::View {
                // The inherited query must still run (§8.3), exactly as a
                // new one must: `changes.query` is the repair path, never a
                // revision that publishes a descriptor that cannot read.
                let inherited: brain_core::ViewQuery = next
                    .query
                    .as_deref()
                    .and_then(|q| serde_json::from_str(q).ok())
                    .ok_or_else(|| {
                        refuse(format!(
                            "the stored query of {} is missing or malformed; pass changes.query to replace it",
                            a.r#ref
                        ))
                    })?;
                next.query = Some(
                    super::descriptors::stored_view_query(state, &brain_name, &inherited)
                        .await
                        .map_err(|e| {
                            refuse(format!(
                                "the inherited query of {} no longer runs ({e}); pass changes.query to repair it",
                                a.r#ref
                            ))
                        })?,
                );
            }
            // needs_evidence is DERIVED: recompute it from the revision's
            // actual evidence, never copy it from the prior version. The
            // inherited evidence must PARSE — a stored blob that doesn't
            // is refused, not silently replaced with "no evidence" (which
            // would launder a malformed row into a clean-looking one).
            let mut typed: Vec<brain_core::record::Evidence> = serde_json::from_str(&next.evidence)
                .map_err(|e| {
                    refuse(format!(
                        "stored evidence on {} is malformed ({e}); pass changes.evidence to replace it",
                        a.r#ref
                    ))
                })?;
            let verdict = check_standards(kind, &next.body, &typed, a.strict.unwrap_or(false))?;
            resolve_record_evidence(state, &mut typed, &verdict.record_pointers).await?;
            next.evidence = serde_json::to_string(&typed).map_err(|er| refuse(er.to_string()))?;
            next.needs_evidence = verdict.needs_evidence;
            let embedded = embed_chunks(state, &next.title, &next.body, kind).await?;
            let chunks = build_chunk_rows(&next, embedded);
            let meta =
                brain_store::publish(&brain.partition, &brain.knowledge, next, chunks).await?;
            Ok(json!({ "ref": a.r#ref, "rev": meta.rev }))
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ForgetArgs {
    /// brain:entity pointer.
    r#ref: String,
    /// Why.
    reason: String,
    // Records a durable drop intent; compaction performs the drop.
    #[serde(default)]
    /// Also record durable drop intent.
    hard: bool,
}

pub async fn forget(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: ForgetArgs = parse_args(args)?;
    // One request-time snapshot, taken before the brain open and the
    // write lock: the tombstone stamps THIS writer, even if the session
    // expires or refreshes while the write waits.
    let session = state.session(session_id);
    if a.reason.trim().is_empty() {
        return Err(refuse("forget requires a reason"));
    }
    let Pointer::Record {
        brain: brain_name,
        entity,
    } = parse_ref(state, &a.r#ref)?
    else {
        return Err(refuse("forget takes a record ref (brain:entity)"));
    };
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
    tomb.origin = origin_json(state, session_id, &session);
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
