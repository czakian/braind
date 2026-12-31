//! plan — the ledger, one verb (DESIGN-v1 §6, §8.2).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "plan",
            "Plan ledger, one verb (items, deps, docket): op add|update|get|list|link|claim|release|propose|accept|reject.",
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
    /// Short slug (phase, bug, task).
    item_type: Option<String>,
    #[serde(default)]
    /// Item title.
    title: Option<String>,
    #[serde(default)]
    /// Searchable detail.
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
    /// [type, ref] pairs for the task.
    add_refs: Vec<(String, String)>,
    #[serde(default)]
    /// update/docket ops: history note.
    note: Option<String>,
    #[serde(default)]
    /// CAS guard: current status must match.
    expect_status: Option<String>,
    #[serde(default)]
    /// List: open items whose deps are done.
    ready: Option<bool>,
    // get also returns related: one semantic hop from the item's text
    // (an assignment is brain + id, fetched exact via get).
    #[serde(default)]
    /// get: include related (default true).
    related: Option<bool>,
    #[serde(default)]
    /// get: related search set (default: attach set).
    brains: Vec<String>,
    // ── Docket ops (M3, item 42): claim | release | propose | accept | reject ──
    // A claim stamps this session's registered agent_id; propose binds
    // the claim epoch + evidence + checklist; only accept/reject leave
    // awaiting_review — update can never set it.
    #[serde(default)]
    /// claim: read | ask | edit (edit needs worktree).
    mode: Option<String>,
    // Falls back to a delegation item's data.gate_agent_id (its
    // delegator by default).
    #[serde(default)]
    /// claim: gate agent for accept/reject.
    gate_agent_id: Option<String>,
    #[serde(default)]
    /// claim: worktree (required for mode edit).
    worktree: Option<String>,
    // Lease length in seconds (default: the daemon's [bus]
    // docket_lease_secs; 0 = already elapsing).
    #[serde(default)]
    /// claim: lease seconds.
    lease_secs: Option<u64>,
    #[serde(default)]
    /// propose: evidence pointers (must resolve live).
    evidence: Vec<String>,
    // The whole checklist, replace-all; propose binds its digest,
    // entries in order.
    #[serde(default)]
    /// claim/propose: full checklist (replace-all).
    checklist: Option<Vec<ChecklistArg>>,
    // A stale claimant/proposer loses loudly, never silently rebinds.
    #[serde(default)]
    /// claim/propose: claim epoch must match.
    expected_epoch: Option<i64>,
}

/// Checklist entry (`idx` assigned in order).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChecklistArg {
    /// Entry text.
    text: String,
    #[serde(default)]
    /// Entry done.
    done: bool,
}

/// The ops of the one verb.
const OPS: [&str; 10] = [
    "add", "update", "get", "list", "link", "claim", "release", "propose", "accept", "reject",
];

/// Every argument is loud on the ops that do not consume it, never
/// silently ignored: the ops share one argument struct, so each row
/// here names the ops that read that field. An unknown op is left to
/// the dispatch, which names the list.
fn check_arguments(a: &PlanArgs) -> Result<()> {
    let op = a.op.as_str();
    if !OPS.contains(&op) {
        return Ok(());
    }
    let arguments: &[(&str, bool, &[&str])] = &[
        ("item_type", a.item_type.is_some(), &["add", "list"]),
        ("title", a.title.is_some(), &["add", "update"]),
        ("description", a.description.is_some(), &["add", "update"]),
        ("priority", a.priority.is_some(), &["add", "update"]),
        ("requires", !a.requires.is_empty(), &["add", "link"]),
        ("data", a.data.is_some(), &["add", "update"]),
        (
            "id",
            a.id.is_some(),
            &[
                "update", "get", "link", "claim", "release", "propose", "accept", "reject",
            ],
        ),
        ("status", a.status.is_some(), &["update", "list"]),
        ("add_refs", !a.add_refs.is_empty(), &["update"]),
        (
            "note",
            a.note.is_some(),
            &["update", "claim", "release", "propose", "accept", "reject"],
        ),
        ("expect_status", a.expect_status.is_some(), &["update"]),
        ("ready", a.ready.is_some(), &["list"]),
        ("related", a.related.is_some(), &["get"]),
        ("brains", !a.brains.is_empty(), &["get"]),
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
    for (field, present, ops) in arguments {
        if *present && !ops.contains(&op) {
            return Err(refuse(format!(
                "plan {op} does not take {field} (only {})",
                ops.join(" | ")
            )));
        }
    }
    Ok(())
}

/// Pointers in a `related` block.
const RELATED_N: usize = 5;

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
                // The item's own row is usually the best hit for its own
                // text, so ask for one more than is returned.
                n: Some(RELATED_N + 1),
                // No text budget: only pointers leave this function, and
                // envelope text that is dropped here must not crowd them
                // out. `n` alone bounds the list.
                budget_tokens: Some(usize::MAX),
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

/// `record` refs naming a record or a chunk of one are stored under its
/// brain's canonical name (§2) and resolved entity id, one spelling per
/// target, so that the record can list the items citing it. A row pointer,
/// or a brain this host does not know, is stored as written; text that is
/// not a pointer is refused. The record need not exist yet.
async fn canonical_item_refs(
    state: &AppState,
    refs: Vec<(String, String)>,
) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(refs.len());
    for (i, (ref_type, target)) in refs.into_iter().enumerate() {
        if ref_type != "record" {
            out.push((ref_type, target));
            continue;
        }
        let bad = |e: String| refuse(format!("add_refs[{i}] {target:?}: {e}"));
        let pointer = parse_ref(state, &target).map_err(|e| bad(e.to_string()))?;
        let entry = match &pointer {
            Pointer::Row { .. } => None,
            _ => state.catalog.get(pointer.brain())?,
        };
        let Some(entry) = entry else {
            out.push((ref_type, target));
            continue;
        };
        let canonical = pointer
            .brain()
            .canonical(&entry.origin)
            .map_err(|e| bad(e.to_string()))?;
        let brain = state.brain(pointer.brain()).await?;
        let resolved = |entity: &str| -> Result<String> {
            Ok(brain
                .partition
                .resolve(entity)?
                .map_or_else(|| entity.to_string(), |s| s.entity_id))
        };
        let stored = match &pointer {
            Pointer::Chunk { entity, range, .. } => {
                Pointer::chunk(canonical, resolved(entity)?, *range)
            }
            Pointer::Record { entity, .. } => Pointer::record(canonical, resolved(entity)?),
            Pointer::Row { .. } => pointer.clone(),
        };
        out.push((ref_type, stored.to_string()));
    }
    Ok(out)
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
    check_arguments(&a)?;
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
            // Before the lock: a ref may name another brain, which opens it.
            let add_refs = canonical_item_refs(state, a.add_refs).await?;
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
                    add_refs,
                    note: a.note,
                    expect_status: a.expect_status,
                    actor: actor_str,
                    // The session's registered agent_id: lets a claim HOLDER
                    // pause/resume its own held item (item 72).
                    holder_agent_id: state.session(session_id).agent_id.clone(),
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
                let evidence: Value = match item.proposal_evidence_json.as_deref() {
                    Some(s) => serde_json::from_str(s).map_err(|e| {
                        refuse(format!(
                            "stored proposal evidence on item {id} is malformed: {e}"
                        ))
                    })?,
                    None => json!([]),
                };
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
            // Lazy expiry runs before claim state is listed or the
            // ready frontier is computed (item 64 F11): there is no
            // background timer, so a scheduler polling only `list`
            // would otherwise never see a crashed worker's expired
            // claim return to `open`.
            brain
                .partition
                .ledger()
                .expire_leases(crate::bus::EXPIRY_ACTOR, &chrono::Utc::now().to_rfc3339())?;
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
            use brain_store::ledger::{DocketExtras, Transition};
            let id = require(a.id, "id", op)?;
            let actor_str = actor.expect("docket ops constructed an actor above");
            // The checklist and the propose epoch check ride the
            // transition's ONE transaction (item 64 F4): a refused
            // claim/propose never touches the holder's checklist.
            let extras = DocketExtras {
                checklist: a.checklist.as_ref().map(|entries| {
                    entries
                        .iter()
                        .map(|e| (e.text.clone(), e.done))
                        .collect::<Vec<_>>()
                }),
                expected_epoch: (op == "propose").then_some(a.expected_epoch).flatten(),
                note: a.note.clone(),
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
                        Some(secs) => {
                            let secs_i64 = i64::try_from(secs).map_err(|_| {
                                refuse(format!("lease_secs {secs} exceeds supported duration"))
                            })?;
                            let delta = chrono::TimeDelta::try_seconds(secs_i64).ok_or_else(|| {
                                refuse(format!("lease_secs {secs} exceeds supported duration"))
                            })?;
                            chrono::Utc::now()
                                .checked_add_signed(delta)
                                .ok_or_else(|| {
                                    refuse(format!("lease_secs {secs} overflows UTC timestamp"))
                                })?
                                .to_rfc3339()
                        }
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
                // A proposer that names the epoch it worked under
                // loses loudly if that claim no longer holds (the
                // store checks it inside the transition's tx, after
                // the same lazy sweep `docket_transition` runs).
                "propose" => Transition::Propose {
                    evidence: a.evidence.clone(),
                },
                "accept" => Transition::Accept,
                "reject" => Transition::Reject,
                _ => unreachable!("the arm pattern is the closed list"),
            };
            let item = state
                .docket_transition_with(&name, id, transition, &actor_str, &extras)
                .await?;
            serde_json::to_value(&item).map_err(|e| refuse(e.to_string()))
        }
        other => Err(refuse(format!(
            "unknown plan op {other:?}: expected add | update | get | list | link | claim | release | propose | accept | reject"
        ))),
    }
}
