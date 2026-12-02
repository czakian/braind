//! plan — the ledger, one verb (DESIGN-v1 §6, §8.2).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "plan",
            "The plan ledger, one verb: exact operational state (items, deps, events, refs). An assignment is brain + id, fetched exact via get — the dispatch contract; get also returns related: one semantic hop from the item's text. The first add generates the ledger's view descriptor. Docket ops claim|release|propose|accept|reject drive leased work (a claim stamps this session's registered agent_id; propose binds the claim epoch + evidence + checklist; only accept/reject leave awaiting_review — update can never set it).",
            PlanArgs,
            plan
        ),
    ]
}

// ── plan: the ledger, one verb (DESIGN-v1 §6, §8) ───────────────────────

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanArgs {
    /// The plan's brain.
    brain: String,
    /// add | update | get | list | link | claim | release | propose | accept | reject
    op: String,
    #[serde(default)]
    /// Short slug (phase, bug, task, ...).
    item_type: Option<String>,
    #[serde(default)]
    /// Item title.
    title: Option<String>,
    #[serde(default)]
    /// The embedded, searchable part.
    description: Option<String>,
    #[serde(default)]
    /// Priority (higher first).
    priority: Option<i64>,
    #[serde(default)]
    /// Dependency item ids.
    requires: Vec<i64>,
    #[serde(default)]
    /// JSON escape hatch.
    data: Option<Value>,
    #[serde(default)]
    /// Item id.
    id: Option<i64>,
    #[serde(default)]
    /// open | in_progress | blocked | done | dropped
    status: Option<String>,
    #[serde(default)]
    /// [type, ref] pairs wiring commits/records/files to the task.
    add_refs: Vec<(String, String)>,
    #[serde(default)]
    /// Event note on a status change.
    note: Option<String>,
    #[serde(default)]
    /// CAS guard: refuse unless the current status matches.
    expect_status: Option<String>,
    #[serde(default)]
    /// List only the derived frontier (open, deps done).
    ready: Option<bool>,
    #[serde(default)]
    /// get: include related — one semantic hop using the item's title and description as the query (default true).
    related: Option<bool>,
    #[serde(default)]
    /// get: where the related hop searches — names or prefixes (default: the session's attach set, else this brain).
    brains: Vec<String>,
    // ── Docket ops (M3, item 42): claim | release | propose | accept | reject ──
    #[serde(default)]
    /// claim: intended mode — read | ask | edit (edit requires worktree). Falls back to a delegation item's data.mode.
    mode: Option<String>,
    #[serde(default)]
    /// claim: the gate agent who accepts/rejects the proposal. Falls back to a delegation item's data.gate_agent_id (its delegator by default).
    gate_agent_id: Option<String>,
    #[serde(default)]
    /// claim: the worktree this claim owns (required for mode edit).
    worktree: Option<String>,
    #[serde(default)]
    /// claim: lease length in seconds (default: the daemon's [bus] docket_lease_secs; 0 = already elapsing).
    lease_secs: Option<u64>,
    #[serde(default)]
    /// propose: evidence pointers; each must resolve to a live record, row, or bus event.
    evidence: Vec<String>,
    #[serde(default)]
    /// claim/propose: the whole checklist, replace-all (propose binds its digest; entries in order).
    checklist: Option<Vec<ChecklistArg>>,
    #[serde(default)]
    /// claim/propose: refuse unless the item's claim epoch still matches (a stale claimant/proposer loses loudly, never silently rebinds).
    expected_epoch: Option<i64>,
}

/// One checklist entry on the wire (`idx` is assigned in order).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChecklistArg {
    /// The entry's text.
    text: String,
    #[serde(default)]
    /// Whether this entry is done.
    done: bool,
}

/// Pointers in a `related` block.
const RELATED_N: usize = 5;
const RELATED_BUDGET: usize = 2048;

/// `plan get {related}` (§8.3): the records and rows near a task arrive
/// with it, so a dispatched agent starts from the knowledge grounding its
/// assignment without composing a query. Compact pointers — titles and
/// scores; the agent follows what it needs. Never fails the exact read:
/// an unavailable search is reported instead.
async fn related(
    state: &AppState,
    session_id: &str,
    brain: &BrainName,
    item: &brain_store::Item,
    explicit: &[String],
) -> Value {
    let session = state.session(session_id);
    let names: Vec<String> = if !explicit.is_empty() {
        explicit.to_vec()
    } else if session.attachments.is_empty() {
        vec![brain.to_string()]
    } else {
        vec![]
    };
    let attempt = async {
        let set = resolve_read_set(state, &session, Some(&names)).await?;
        let stores: Vec<AttachedBrain<'_>> = set
            .iter()
            .map(|(name, b, floor)| AttachedBrain {
                brain: name.clone(),
                canonical: b.canonical.clone(),
                partition: &b.partition,
                knowledge: &b.knowledge,
                window_floor: floor.clone(),
            })
            .collect();
        let own = Pointer::item(brain.clone(), item.id);
        let resp = think_over(
            &stores,
            state.embedder.as_ref(),
            state.encoder.as_ref(),
            &super::descriptors::DaemonViews(state),
            &SearchArgs {
                query: format!("{}\n{}", item.title, item.description),
                n: Some(RELATED_N + 1),
                budget_tokens: Some(RELATED_BUDGET),
                ..Default::default()
            },
        )
        .await?;
        Ok::<_, ToolError>(
            resp.results
                .iter()
                .filter(|e| e.pointer != own)
                .take(RELATED_N)
                .map(|e| {
                    // A record is the unit of knowledge to follow; a
                    // row or view is its own pointer.
                    json!({
                        "ref": e.record().unwrap_or(&e.pointer).to_string(),
                        "source": e.source(),
                        "brain": e.brain,
                        "title": e.title(),
                        "score": e.score,
                    })
                })
                .collect::<Vec<_>>(),
        )
    };
    match attempt.await {
        Ok(hits) => json!(hits),
        Err(e) => json!({ "error": e.to_string() }),
    }
}

fn require<T>(v: Option<T>, what: &str, op: &str) -> Result<T> {
    v.ok_or_else(|| refuse(format!("plan {op} requires {what}")))
}

/// Bounded title preview for emit bodies/payloads: the event is a
/// completion signal, not a copy of the item (the item ref is the
/// payload path).
fn preview(title: &str) -> String {
    title.chars().take(200).collect()
}

/// The E3 emit for one closed-list plan transition (item 26): a
/// completion-class daemon fact (daemon-emitted facts are completion
/// or presence_delta), targeted EXPLICITLY at this plan brain — the
/// space whose log carries it; subscriptions match at read time.
/// The `source_event_id` is minted HERE, before the ledger
/// transaction opens; the row then commits atomically with the
/// transition or not at all.
fn transition_emit(
    brain: &BrainName,
    transition: &'static str,
    body: String,
    actor: &str,
    title: &str,
    item_id: Option<i64>,
) -> brain_store::OutboxEmit {
    let mut emit = brain_store::OutboxEmit::new(
        ulid::Ulid::new().to_string(),
        brain.as_str(),
        brain_store::EventClass::Completion,
        body,
    );
    emit.data = json!({
        "transition": transition,
        "actor": actor,
        "title": preview(title),
        "item_ref": item_id.map(|id| format!("{brain}:items:{id}")),
        "item_id": item_id,
    });
    emit
}

fn with_projection(item: &brain_store::Item, projection: &str) -> Result<Value> {
    let mut v = serde_json::to_value(item).map_err(|e| refuse(e.to_string()))?;
    v["projection"] = json!(projection);
    Ok(v)
}

pub async fn plan(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: PlanArgs = parse_args(args)?;
    // The ledger actor exists only for the ops that stamp one (add,
    // update): constructing it for list/get/link would spend a second
    // durable session heartbeat on a value nobody consumes (dispatch
    // already heartbeats every verb). For add/update the snapshot is
    // the request-time one, taken before the brain open and the write
    // lock, so an expiry or refresh while the write waits cannot lose
    // or swap the writer.
    // The docket-only fields are loud on the ops that do not consume
    // them (never silently ignored): they exist only for these rows
    // of the transition table. Legacy calls never carry them.
    {
        let docket_only: &[(&str, bool, &[&str])] = &[
            ("mode", a.mode.is_some(), &["claim"]),
            ("gate_agent_id", a.gate_agent_id.is_some(), &["claim"]),
            ("worktree", a.worktree.is_some(), &["claim"]),
            ("lease_secs", a.lease_secs.is_some(), &["claim"]),
            ("evidence", !a.evidence.is_empty(), &["propose"]),
            ("checklist", a.checklist.is_some(), &["claim", "propose"]),
            (
                "expected_epoch",
                a.expected_epoch.is_some(),
                &["claim", "propose"],
            ),
        ];
        for (field, present, ops) in docket_only {
            if *present && !ops.contains(&a.op.as_str()) {
                return Err(refuse(format!(
                    "plan {} does not take {field} (only {})",
                    a.op,
                    ops.join(" | ")
                )));
            }
        }
    }
    let actor = matches!(
        a.op.as_str(),
        "add" | "update" | "claim" | "release" | "propose" | "accept" | "reject"
    )
    .then(|| origin_json(state, session_id, &state.session(session_id)));
    let name = parse_name(state, &a.brain)?;
    let brain = state.brain(&name).await?;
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
            // E3 closed list: only a delegation creation emits here
            // (payload only; epic 13 owns the delegation UX). Every
            // other item_type is byte-identical legacy behavior.
            let actor_str = actor.as_deref().expect("add constructed an actor above");
            let emit = (item_type == "delegation").then(|| {
                transition_emit(
                    &name,
                    "delegation_created",
                    format!("delegation item created in {name}: {}", preview(&title)),
                    actor_str,
                    &title,
                    None,
                )
            });
            let item = brain.partition.ledger().add(
                &brain_store::ledger::NewItem {
                    item_type,
                    title,
                    description,
                    priority: a.priority.unwrap_or(0),
                    requires: a.requires,
                    data: a.data.map(|d| d.to_string()),
                    hop_count: 0,
                    emit,
                },
                actor_str,
            )?;
            let projection = project_deferred(
                state,
                &brain,
                &crate::projection::item_ref(item.id),
                Some(&item.projection_text()),
            )
            .await;
            let mut v = with_projection(&item, projection)?;
            // The ledger's view descriptor (§8.3) is generated with its
            // first item: from then on, "what is the state of <brain>"
            // finds it.
            if brain.partition.ledger().count()? == 1 {
                v["descriptor"] = json!(super::descriptors::describe_ledger(state, &brain).await);
            }
            Ok(v)
        }
        "update" => {
            let id = require(a.id, "id", "update")?;
            let _guard = brain.write_lock().await;
            reconcile_if_dirty(state, &brain).await;
            // E3 closed list: status -> done and -> blocked emit. The
            // ledger writes the row only on a REAL transition inside
            // its transaction (a CAS failure or same-status rewrite
            // emits nothing), so preparing it here cannot over-emit.
            let actor_str = actor.expect("update constructed an actor above");
            let emit = match a.status.as_deref() {
                Some(next @ ("done" | "blocked")) => Some(transition_emit(
                    &name,
                    if next == "done" {
                        "status_done"
                    } else {
                        "status_blocked"
                    },
                    format!("plan item {name}:items:{id} status -> {next}"),
                    &actor_str,
                    a.title.as_deref().unwrap_or_default(),
                    Some(id),
                )),
                _ => None,
            };
            let (item, reproject) = brain.partition.ledger().update(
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
                    actor: actor_str,
                    emit,
                },
            )?;
            let projection = if reproject {
                project_deferred(
                    state,
                    &brain,
                    &crate::projection::item_ref(item.id),
                    Some(&item.projection_text()),
                )
                .await
            } else {
                "unchanged"
            };
            with_projection(&item, projection)
        }
        "get" => {
            let id = require(a.id, "id", "get")?;
            // The lazy expiry sweep runs before claim state is
            // reported (the D2 contract): a lease that elapsed while
            // nothing touched this brain releases at this read. An
            // item with no lease (every legacy row) is untouched, so
            // legacy get bytes are unchanged.
            brain
                .partition
                .ledger()
                .expire_leases(crate::bus::EXPIRY_ACTOR, &chrono::Utc::now().to_rfc3339())?;
            let detail = brain.partition.ledger().get(id)?;
            let mut v = serde_json::to_value(&detail).map_err(|e| refuse(e.to_string()))?;
            // Docket state (M3) joins ONLY when non-default: the flat
            // claim/proposal columns already skip when unset (D1),
            // and the structured claim/proposal/checklist/blockers
            // blocks below appear only for a docket-touched item —
            // an untouched item's get bytes stay the legacy ones (G1).
            let item = &detail.item;
            if item.claim_agent_id.is_some() || item.claim_epoch != 0 {
                let mut claim = json!({
                    "agent_id": item.claim_agent_id,
                    "epoch": item.claim_epoch,
                });
                if let Some(lease) = &item.lease_until {
                    claim["lease_until"] = json!(lease);
                }
                if let Some(mode) = &item.mode {
                    claim["mode"] = json!(mode);
                }
                if let Some(gate) = &item.gate_agent_id {
                    claim["gate_agent_id"] = json!(gate);
                }
                if let Some(worktree) = &item.worktree {
                    claim["worktree"] = json!(worktree);
                }
                v["claim"] = claim;
            }
            if let Some(epoch) = item.proposal_epoch {
                let evidence: Value = item
                    .proposal_evidence_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!([]));
                v["proposal"] = json!({
                    "epoch": epoch,
                    "evidence": evidence,
                    "checklist_digest": item.proposal_checklist_digest,
                });
            }
            let checklist = brain.partition.ledger().checklist(id)?;
            if !checklist.is_empty() {
                v["checklist"] =
                    serde_json::to_value(&checklist).map_err(|e| refuse(e.to_string()))?;
            }
            let blockers = brain.partition.ledger().unresolved_blockers(id)?;
            if !blockers.is_empty() {
                v["blockers"] = json!(blockers);
            }
            if a.related.unwrap_or(true) {
                v["related"] = related(state, session_id, &name, &detail.item, &a.brains).await;
            }
            Ok(v)
        }
        "list" => {
            let items = brain.partition.ledger().list(&ItemFilter {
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
            brain.partition.ledger().link(id, &a.requires)?;
            Ok(serde_json::to_value(&brain.partition.ledger().get(id)?)
                .map_err(|e| refuse(e.to_string()))?)
        }
        // The docket rows (M3): one daemon transition table (D2)
        // behind every op — this layer only shapes the wire fields
        // into a `Transition` and stamps the session's identity.
        // `AppState::docket_transition` runs the lazy expiry sweep
        // first, so a claim never observes an unreleased stale lease.
        op @ ("claim" | "release" | "propose" | "accept" | "reject") => {
            use brain_store::ledger::Transition;
            let id = require(a.id, "id", op)?;
            let actor_str = actor.expect("docket ops constructed an actor above");
            let replace_checklist = |entries: &[ChecklistArg]| -> Result<()> {
                let rows: Vec<(&str, bool)> =
                    entries.iter().map(|e| (e.text.as_str(), e.done)).collect();
                brain.partition.ledger().replace_checklist(id, &rows)?;
                Ok(())
            };
            let transition = match op {
                "claim" => {
                    // The claim stamp is the SESSION's registered
                    // agent_id — addressing (who the completion and
                    // the claim name), not authorization. An
                    // unregistered session has no name to stamp.
                    let session = state.session(session_id);
                    let agent_id = session.agent_id.clone().ok_or_else(|| {
                        refuse(
                            "plan claim requires a registered agent: \
                             register via attach agent first",
                        )
                    })?;
                    // A delegation item records its intended mode/gate
                    // in data (bus delegate); explicit claim fields win.
                    let current = brain.partition.ledger().get(id)?;
                    let data: Value =
                        serde_json::from_str(&current.item.data).unwrap_or_else(|_| json!({}));
                    let from_data = |key: &str| {
                        data.get(key)
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_string)
                    };
                    // An explicit lease_secs resolves here against the
                    // wall clock; absent, the empty lease asks
                    // docket_transition for the [bus] default (D2).
                    let lease_until = match a.lease_secs {
                        Some(secs) => (chrono::Utc::now()
                            + chrono::Duration::seconds(
                                i64::try_from(secs).unwrap_or(i64::MAX),
                            ))
                        .to_rfc3339(),
                        None => String::new(),
                    };
                    Transition::Claim {
                        agent_id,
                        lease_until,
                        mode: a.mode.clone().or_else(|| from_data("mode")),
                        gate_agent_id: a
                            .gate_agent_id
                            .clone()
                            .or_else(|| from_data("gate_agent_id")),
                        worktree: a.worktree.clone(),
                        expected_epoch: a.expected_epoch,
                    }
                }
                "release" => Transition::Release,
                "propose" => {
                    // The replace-all checklist lands BEFORE the
                    // transition so the digest propose binds (inside
                    // its own transaction) is this list's.
                    if let Some(entries) = &a.checklist {
                        replace_checklist(entries)?;
                    }
                    // A proposer that names the epoch it worked under
                    // loses loudly if that claim no longer holds —
                    // the proposal must never silently rebind to a
                    // re-claimed epoch (checked after the same lazy
                    // sweep the transition itself runs).
                    if let Some(expected) = a.expected_epoch {
                        brain.partition.ledger().expire_leases(
                            crate::bus::EXPIRY_ACTOR,
                            &chrono::Utc::now().to_rfc3339(),
                        )?;
                        let current = brain.partition.ledger().get(id)?;
                        if current.item.claim_epoch != expected {
                            return Err(ToolError::from(StoreError::EpochStale {
                                id,
                                proposal_epoch: Some(expected),
                                claim_epoch: current.item.claim_epoch,
                            }));
                        }
                    }
                    Transition::Propose {
                        evidence: a.evidence.clone(),
                    }
                }
                "accept" => Transition::Accept,
                "reject" => Transition::Reject,
                _ => unreachable!("the arm pattern is the closed list"),
            };
            let item = state
                .docket_transition(&name, id, transition, &actor_str)
                .await?;
            // A claim's initial checklist lands only once the claim
            // holds (propose replaced above, before its digest).
            if op == "claim" {
                if let Some(entries) = &a.checklist {
                    replace_checklist(entries)?;
                }
            }
            serde_json::to_value(&item).map_err(|e| refuse(e.to_string()))
        }
        other => Err(refuse(format!(
            "unknown plan op {other:?}: expected add | update | get | list | link | claim | release | propose | accept | reject"
        ))),
    }
}
