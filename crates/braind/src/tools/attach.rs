//! attach / detach / discover / delete — the partition plane (DESIGN-v1 §8.2).

use brain_core::chunk::{chunk, ContentType, DEFAULT_MAX_TOKENS};

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        // M2 diet: tool text only disambiguates the call; the long-form
        // semantics live in DESIGN-v1 §8 and the handler comments below.
        tool!(
            "attach",
            "Bind brains or prefixes (plan/) to this session; create:true creates them, write sets the learn target, agent registers labels (returns agent_id, restored: fresh|live|expired).",
            AttachArgs,
            attach
        ),
        tool!("detach", "Unbind names or prefixes from this session.", DetachArgs, detach),
        tool!(
            "discover",
            "List partitions; query/cwd ranks them, attach:<0..1> auto-attaches matches (+skills/), agents:true adds the roster.",
            DiscoverArgs,
            discover
        ),
        tool!(
            "delete",
            "Delete a brain partition (children survive); confirm must echo its name.",
            DeleteArgs,
            delete
        ),
    ]
}

// ── attach / detach / discover / delete ─────────────────────────────────

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AttachArgs {
    #[serde(default)]
    /// Brain names (plan/foo) or prefixes (plan/).
    brains: Vec<String>,
    #[serde(default)]
    /// Repo path for project-brain auto-discovery.
    cwd: Option<String>,
    #[serde(default)]
    /// Attach the cwd-mapped project brain.
    auto: bool,
    // Window override in days for these attachments; 0 = unbounded.
    #[serde(default)]
    /// Window days; 0 = unbounded.
    window: Option<u32>,
    #[serde(default)]
    /// Create missing named brains (never a prefix).
    create: bool,
    #[serde(default)]
    /// Default learn target (must be attached).
    write: Option<String>,
    #[serde(default)]
    /// With create: ranking description for the new brain.
    description: Option<String>,
    // With create + one exact name only: stamps the new brain's kind
    // ('space' | 'bundle'), immutable after creation; a bundle's delete
    // closeout is gated and recorded on its space.
    #[serde(default)]
    /// With create: 'space'|'bundle' (one exact name only).
    kind: Option<String>,
    // The space a kind:'bundle' brain belongs to; that space cannot be
    // deleted while the bundle names it.
    #[serde(default)]
    /// With kind:'bundle': its space brain.
    space: Option<String>,
    // Registers this session's self-described labels (provenance only,
    // no authority); the daemon assigns (or resumes) the agent_id. An
    // agent-only attach registers without binding brains.
    #[serde(default)]
    /// Register session labels; returns agent_id.
    agent: Option<AgentLabels>,
}

/// Self-described registration labels (R3 intake). Every field is
/// provenance the agent asserts about itself; the daemon stores it
/// verbatim and never validates it as authority (trusted-local).
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AgentLabels {
    #[serde(default)]
    /// Harness (muse, claude, codex).
    harness: Option<String>,
    #[serde(default)]
    /// Model serving this session.
    model: Option<String>,
    #[serde(default)]
    /// Harness session id.
    harness_session: Option<String>,
    #[serde(default)]
    /// Working directory (default: attach cwd).
    cwd: Option<String>,
    #[serde(default)]
    /// Persona label or record pointer.
    persona: Option<String>,
    #[serde(default)]
    /// N2 opt-in explicit role identity (distinct from shareable persona).
    role: Option<String>,
    #[serde(default)]
    /// Owner force-reassign of a live role to this session.
    force_role: Option<bool>,
    #[serde(default)]
    /// Spawning agent's agent_id (child sessions).
    parent_agent_id: Option<String>,
    #[serde(default)]
    /// Tag-prefix subscriptions (replaces the set).
    subscriptions: Option<Vec<String>>,
}

/// The project brain a cwd's `.braind/brain.toml` marker maps to (§2);
/// the walk lives in [`crate::marker`], shared with the hook runtime.
fn discover_cwd_brain(cwd: &str) -> Option<String> {
    crate::marker::project_brain(std::path::Path::new(cwd))
}

fn attachment_json(session: &Session) -> Value {
    json!({
        "attached": session.attachments.iter().map(|a| a.spec.to_string()).collect::<Vec<_>>(),
        "write": session.write_target.as_ref().map(|w| w.to_string()),
    })
}

pub async fn attach(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: AttachArgs = parse_args(args)?;
    let mut specs: Vec<NameSpec> = a
        .brains
        .iter()
        .map(|n| parse_spec(state, n))
        .collect::<Result<_>>()?;
    // D3 kind wire: `kind`/`space` stamp a CREATED brain's
    // space/bundle kind, so they are valid ONLY with create:true
    // and exactly one exact name (never a prefix, never auto, never
    // a batch — the kind describes THE new brain). Validated before
    // anything is opened or created, so a refusal changes nothing.
    // Absent both, this is `None` and the legacy path below is
    // byte-identical.
    let requested_kind: Option<brain_store::partition::PartitionKind> = match (
        a.kind.as_deref(),
        a.space.as_deref(),
    ) {
        (None, None) => None,
        (kind, space) => {
            if !a.create {
                return Err(refuse("kind/space are valid only with create:true"));
            }
            let target = match (a.auto, specs.as_slice()) {
                    (false, [NameSpec::Exact(n)]) => n.clone(),
                    _ => {
                        return Err(refuse(
                            "kind/space require exactly one exact brain name (never a prefix, a batch, or auto)",
                        ))
                    }
                };
            Some(match (kind, space) {
                (Some("space"), None) => brain_store::partition::PartitionKind::Space,
                (Some("space"), Some(_)) => {
                    return Err(refuse("space is valid only with kind:'bundle'"))
                }
                (Some("bundle"), Some(s)) => {
                    let space_name = parse_name(state, s)?;
                    if space_name == target {
                        return Err(refuse("a bundle cannot name itself as its space"));
                    }
                    brain_store::partition::PartitionKind::Bundle { space: space_name }
                }
                (Some("bundle"), None) => {
                    return Err(refuse("kind:'bundle' requires space:<brain>"))
                }
                (None, Some(_)) => return Err(refuse("space requires kind:'bundle'")),
                (Some(other), _) => {
                    return Err(refuse(format!(
                        "unknown kind {other:?}: expected 'space' | 'bundle'"
                    )))
                }
                (None, None) => unreachable!("the outer match excluded it"),
            })
        }
    };
    let mut cwd_brain: Option<BrainName> = None;
    if a.auto {
        if let Some(cwd) = &a.cwd {
            if let Some(b) = discover_cwd_brain(cwd) {
                let b = parse_name(state, &b)?;
                let spec = NameSpec::Exact(b.clone());
                if !specs.contains(&spec) {
                    specs.push(spec);
                }
                cwd_brain = Some(b);
            }
        }
    }
    if specs.is_empty() && a.agent.is_none() {
        return Err(refuse(
            "nothing to attach: name brains (or prefixes like plan/), or pass auto with a cwd that has a .braind/brain.toml marker",
        ));
    }
    // Refusal-at-subscribe for attach-carried subscriptions:
    // validate before any brain is opened/created or scope commits.
    if let Some(subs) = a.agent.as_ref().and_then(|l| l.subscriptions.as_ref()) {
        state
            .precheck_subscriptions(subs)
            .map_err(|e| refuse(e.to_string()))?;
    }
    let override_days = a.window.map(|w| if w == 0 { None } else { Some(w) });
    let write_target_refusal =
        |w: &BrainName| refuse(format!("write target {w} is not attached to this session"));

    // The write target is validated against the PROSPECTIVE union of prior
    // and new attachments BEFORE anything is opened, created, or attached:
    // a refusal must leave the session exactly as it found it.
    let write = a
        .write
        .as_deref()
        .map(|w| parse_name(state, w))
        .transpose()?;
    let mut write_was_exact = false;
    if let Some(w) = &write {
        let current = state.session(session_id);
        write_was_exact = current
            .attachments
            .iter()
            .any(|a| matches!(&a.spec, NameSpec::Exact(n) if n == w));
        if !specs.iter().any(|sp| sp.covers(w)) && !current.covers(w) {
            return Err(write_target_refusal(w));
        }
    }

    let mut write_observed_via_prefix = false;
    for spec in &specs {
        match spec {
            NameSpec::Exact(name) => match state.brain(name).await {
                Ok(brain) => {
                    // create+kind against an EXISTING brain must not
                    // silently pass as that kind: kinds are set once
                    // at creation, so a mismatch refuses (an exact
                    // match attaches idempotently).
                    if let Some(want) = &requested_kind {
                        let have = brain.partition.partition_kind()?;
                        if &have != want {
                            return Err(refuse(format!(
                                "brain {name} already exists with kind {have:?}; \
                                 refusing to attach it as {want:?} (kinds are set once at creation)"
                            )));
                        }
                    }
                }
                Err(StoreError::NotAPartition(_)) | Err(StoreError::BrainNotFound(_))
                    if a.create =>
                {
                    match &requested_kind {
                        Some(kind) => {
                            state
                                .create_brain_with_kind(
                                    name,
                                    a.description.as_deref().unwrap_or_default(),
                                    kind,
                                )
                                .await?;
                        }
                        None => {
                            state
                                .create_brain(name, a.description.as_deref().unwrap_or_default())
                                .await?;
                        }
                    }
                }
                Err(e) => return Err(e.into()),
            },
            NameSpec::Prefix(p) => {
                if a.create {
                    return Err(refuse(format!(
                        "cannot create a prefix ({p}/): name the brain to create"
                    )));
                }
                // A prefix is a subscription: it need not match anything yet,
                // but everything it matches now must open. Opening the
                // write target here OBSERVES it: that fact is carried
                // into commit-time revalidation below, so a delete that
                // completes after this open cannot rebind the name as a
                // merely-future target.
                for name in state.catalog.expand_prefix(p)? {
                    if write.as_ref() == Some(&name) {
                        write_observed_via_prefix = true;
                    }
                    state.brain(&name).await?;
                }
            }
        }
    }
    #[cfg(test)]
    run_after_open_pause(session_id).await;

    // Registration intake (R3): prepared after every refusal above
    // but NOT committed here — it lands in the SAME registry
    // transaction as the session scope below
    // (`register_and_commit_session_with`). Registration is idempotent on
    // session_id (same agent_id, labels refreshed) and clears
    // ended_at, which makes an agent-carrying attach the explicit
    // resume path for an ended session. Committing it ahead of the
    // scope left a fresh heartbeat over the OLD scope when the scope
    // write then failed, reviving an expired target after restart.
    // It writes only registry.sqlite: zero knowledge records, no
    // partition opened; labels are trusted-local provenance only.
    let pending: Option<(brain_store::RegisterAgent, AgentLabels)> = match a.agent {
        Some(labels) => {
            let input = brain_store::RegisterAgent {
                session_id: session_id.to_string(),
                harness: labels.harness.clone(),
                model: labels.model.clone(),
                harness_session: labels.harness_session.clone(),
                cwd: labels.cwd.clone().or_else(|| a.cwd.clone()),
                persona: labels.persona.clone(),
                parent_agent_id: labels.parent_agent_id.clone(),
                role: labels.role.clone(),
                force_role: labels.force_role.unwrap_or(false),
                subscriptions: labels.subscriptions.clone(),
            };
            // The stored cwd may be the attach-level fallback; the
            // session (and the ack) mirror what is registered.
            let mut labels = labels;
            labels.cwd = input.cwd.clone();
            Some((input, labels))
        }
        None => None,
    };

    // ONE session update: attachments and the write target land together.
    // Explicit `write` wins; the auto-attach cwd default is conditional on
    // the write target being unset AT THIS INSTANT — deciding it from an
    // earlier snapshot let a concurrent explicit choice be clobbered.
    // The commit revalidates every exact brain at persist time
    // under the lock delete holds, so a brain deleted between the
    // opens above and here refuses instead of persisting a stale
    // target; the durable commit precedes the ack below. The write
    // target joins that revalidation only when it was OBSERVED
    // during this attach — an exact attachment (new or prior), a
    // member this request's prefix expansion actually opened, or a
    // partition that exists now. A target covered solely by a
    // prefix that does not exist yet is a future target: it binds
    // now (legacy behavior) and becomes usable once the partition
    // is created, so requiring it would refuse an empty prefix.
    let mut require: Vec<BrainName> = specs
        .iter()
        .filter_map(|sp| match sp {
            NameSpec::Exact(n) => Some(n.clone()),
            NameSpec::Prefix(_) => None,
        })
        .collect();
    if let Some(w) = &write {
        if !require.contains(w)
            && (write_was_exact || write_observed_via_prefix || state.partition_exists(w).await)
        {
            require.push(w.clone());
        }
    }
    let has_agent = pending.is_some();
    // T4b: sample the restore status BEFORE the registration
    // commit below — after it, the id is freshly registered and
    // would always read Live, masking the expired state whose
    // cleared scope the client must rebuild. A status read error
    // is unknown state and refuses the attach (never reported as
    // fresh), mirroring `restore_status`'s contract. No-agent
    // legacy attaches do not sample: their ack is unchanged.
    let restored = if has_agent {
        Some(state.restore_status(session_id)?)
    } else {
        None
    };
    let committed = state
        .update_session_validated_with_registration(
            session_id,
            &require,
            pending.as_ref().map(|(input, _)| input),
            |s| {
                // The agent_id is assigned by the atomic commit itself and
                // stamped on the returned session; the labels land here.
                if let Some((_, labels)) = &pending {
                    s.harness = labels.harness.clone();
                    s.model = labels.model.clone();
                    s.harness_session = labels.harness_session.clone();
                    s.cwd = labels.cwd.clone();
                    s.persona = labels.persona.clone();
                    // Role is NOT stamped here: the registry claim in
                    // the same transaction decides it (omitting role
                    // releases the binding); update_session_inner
                    // mirrors the committed binding onto the session.
                    s.parent_agent_id = labels.parent_agent_id.clone();
                    if let Some(subs) = &labels.subscriptions {
                        s.subscriptions = subs.clone();
                    }
                }
                for spec in &specs {
                    match s.attachments.iter_mut().find(|x| &x.spec == spec) {
                        Some(existing) => {
                            if override_days.is_some() {
                                existing.window = override_days;
                            }
                        }
                        None => s.attachments.push(Attachment {
                            spec: spec.clone(),
                            window: override_days,
                        }),
                    }
                }
                match (&write, &cwd_brain) {
                    (Some(w), _) => {
                        // Re-checked against the FINAL proposed scope: a
                        // detach racing in between the pre-check and here,
                        // or an `end` that committed mid-request and made
                        // the seed rebuild without the old scope, must not
                        // slip through. Returning the error aborts INSIDE
                        // the register+scope transaction — no registration,
                        // no scope write, no cache publication — so the
                        // refusal below leaves the session (ended or not)
                        // exactly as it was.
                        if s.covers(w) {
                            s.write_target = Some(w.clone());
                        } else {
                            return Err(StoreError::WriteTargetNotCovered(w.to_string()));
                        }
                    }
                    (None, Some(b)) if s.write_target.is_none() => s.write_target = Some(b.clone()),
                    _ => {}
                }
                Ok(())
            },
        )
        .await;
    let session = match committed {
        Ok(session) => session,
        Err(StoreError::WriteTargetNotCovered(_)) => {
            return Err(write_target_refusal(write.as_ref().expect("checked")));
        }
        Err(e) => return Err(e.into()),
    };
    // Join groups the committed subscriptions name (ephemeral at the
    // live tail) and leave groups they no longer name — including
    // when the new set names no groups at all.
    let mut attach_tail_groups: Vec<(String, brain_store::GroupJoin)> = Vec::new();
    {
        let keep: Vec<String> = crate::bus::parse_group_specs(&session.subscriptions)
            .map(|specs| {
                specs
                    .iter()
                    .filter_map(|s| match &s.mode {
                        brain_store::DeliveryMode::Group(n) => Some(n.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !keep.is_empty() {
            match state
                .ensure_group_membership_at_tail_joins(session_id)
                .await
            {
                Ok((_specs, joins)) => {
                    attach_tail_groups = joins;
                }
                Err(e) => {
                    tracing::warn!("attach group join failed for {session_id}: {e}");
                }
            }
        }
        state.leave_unsubscribed_groups(session_id, &keep);
    }

    // The agent echo appears ONLY when this call carried the intake:
    // a legacy no-agent attach returns exactly {attached, write}.
    let mut out = attachment_json(&session);
    if let Some(restored) = restored {
        out["agent"] = agent_json(&session, session_id, restored);
        if !attach_tail_groups.is_empty() {
            // A11 on the wire, mirroring bus subscribe.
            out["starts_at_live_tail"] = attach_tail_groups
                .iter()
                .map(|(n, j)| (n.clone(), serde_json::json!(j.starts_at_live_tail)))
                .collect::<serde_json::Map<String, serde_json::Value>>()
                .into();
        }
    }
    Ok(out)
}

/// The registered identity as committed on the session: the daemon-
/// assigned agent_id plus the labels verbatim. `restored` is the
/// restore status sampled BEFORE this call's registration commit
/// (T4b): `fresh` = never seen, `live` = already in memory with its
/// scope intact, `expired` = a retained row past the session TTL (or
/// ended) whose attach scope was cleared — the loud rebuild signal,
/// spelled out under `notice`.
fn agent_json(session: &Session, session_id: &str, restored: crate::state::RestoreStatus) -> Value {
    use crate::state::RestoreStatus;
    let mut agent = json!({
        "agent_id": session.agent_id,
        "harness": session.harness,
        "model": session.model,
        "harness_session": session.harness_session,
        "cwd": session.cwd,
        "persona": session.persona,
        "role": session.role,
        "role_generation": session.role_generation,
        "parent_agent_id": session.parent_agent_id,
        "subscriptions": session.subscriptions,
        "restored": restored_label(restored),
    });
    if restored == RestoreStatus::Expired {
        agent["notice"] = json!(format!(
            "session {session_id} expired: its attach scope was cleared and must be \
             rebuilt — re-attach brains and set a write target before learning"
        ));
    }
    agent
}

/// The wire spelling of a restore status (the attach ack's
/// `agent.restored`, and discover's `session.restored`).
fn restored_label(restored: crate::state::RestoreStatus) -> &'static str {
    use crate::state::RestoreStatus;
    match restored {
        RestoreStatus::Live => "live",
        RestoreStatus::Expired => "expired",
        RestoreStatus::NeverSeen => "fresh",
    }
}

/// One roster entry for discover {agents:true} (R3): labels, derived
/// presence, and the session's durable scope.
fn roster_json(entry: &crate::state::RosterEntry) -> Value {
    let a = &entry.agent;
    let now = chrono::Utc::now();
    // Prefer a live binding for the singular fields; expired rows
    // never shadow a live role.
    let primary = entry
        .roles
        .iter()
        .find(|r| r.is_live(now))
        .or_else(|| entry.roles.first());
    json!({
        "agent_id": a.agent_id,
        "session_id": a.session_id,
        "harness": a.harness,
        "model": a.model,
        "harness_session": a.harness_session,
        "cwd": a.cwd,
        "persona": a.persona,
        "parent_agent_id": a.parent_agent_id,
        "registered_at": a.registered_at.to_rfc3339(),
        "last_heartbeat_at": a.last_heartbeat_at.to_rfc3339(),
        "ended_at": a.ended_at.map(|t| t.to_rfc3339()),
        "present": entry.present,
        "role": primary.map(|r| r.role.clone()),
        "roles": entry.roles.iter().map(|r| json!({"role": r.role, "claim_generation": r.claim_generation, "lease_until": r.lease_until.to_rfc3339(), "live": entry.present && r.is_live(now)})).collect::<Vec<_>>(),
        "role_present": primary.map(|r| entry.present && r.is_live(now)),
        "role_generation": primary.map(|r| r.claim_generation),
        "role_lease_until": primary.map(|r| r.lease_until.to_rfc3339()),
        "wake_capable": entry.wake_capable,
        "wake_adapter": entry.wake_adapter,
        "wake_last_outcome": entry.wake_last_outcome,
        "attached": entry.attachments.iter().map(|x| x.spec.to_string()).collect::<Vec<_>>(),
        "write": entry.write_target.as_ref().map(|w| w.to_string()),
        "subscriptions": entry.subscriptions,
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DetachArgs {
    /// Names or prefixes to detach.
    brains: Vec<String>,
}

pub async fn detach(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: DetachArgs = parse_args(args)?;
    let specs: Vec<NameSpec> = a
        .brains
        .iter()
        .map(|n| parse_spec(state, n))
        .collect::<Result<_>>()?;
    let session = state.update_session(session_id, |s| {
        s.attachments.retain(|x| !specs.contains(&x.spec));
        // The write target must stay covered by what remains.
        if let Some(w) = s.write_target.clone() {
            if !s.covers(&w) {
                s.write_target = None;
            }
        }
    })?;
    Ok(attachment_json(&session))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoverArgs {
    #[serde(default)]
    /// Rank partitions against this text.
    query: Option<String>,
    #[serde(default)]
    /// Rank against this directory's context instead.
    cwd: Option<String>,
    // Attaches every partition scoring at/above the threshold (cosine),
    // plus skills/ always; requires query or cwd. Confirm first.
    #[serde(default)]
    /// Auto-attach threshold 0..1 (+skills/).
    attach: Option<f32>,
    #[serde(default)]
    /// Rebuild the catalog from disk.
    rescan: bool,
    #[serde(default)]
    /// Also return the agent roster.
    agents: bool,
}

/// The utility namespace every discover-attach includes (§8.1).
const ALWAYS: &str = "skills";
/// README characters a cwd context draws on.
const README_CHARS: usize = 600;

/// What a partition is ranked by: its name read as words, then its
/// description. Embedded on the fly — the catalog is small and
/// descriptions change; nothing to keep in sync.
fn rank_text(b: &brain_store::BrainEntry) -> String {
    let words = b.name.as_str().replace(['/', '-', '_'], " ");
    if b.description.trim().is_empty() {
        return words;
    }
    // One chunk's worth: an encoder embeds a document whole or not at
    // all, and the opening of a long description is what names the brain.
    let text = format!("{words}: {}", b.description.trim());
    match chunk(&text, ContentType::Markdown, DEFAULT_MAX_TOKENS)
        .into_iter()
        .next()
    {
        Some(first) => first.text,
        None => text,
    }
}

/// The context a working directory gives a ranking: the project brain
/// its marker maps to, its own name, and the opening of its README.
fn cwd_context(cwd: &str) -> (Option<String>, String) {
    let mapped = discover_cwd_brain(cwd);
    let path = std::path::Path::new(cwd);
    let mut parts: Vec<String> = Vec::new();
    if let Some(m) = &mapped {
        parts.push(m.replace(['/', '-', '_'], " "));
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        parts.push(name.replace(['-', '_', '.'], " "));
    }
    if let Ok(readme) = std::fs::read_to_string(path.join("README.md")) {
        parts.push(readme.chars().take(README_CHARS).collect());
    }
    (mapped, parts.join("\n"))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// What `discover` reads from one partition rather than from the catalog.
#[derive(Default)]
struct Probe {
    /// `None` for a plain or unreadable partition: plain rows gain no keys.
    kind: Option<brain_store::partition::PartitionKind>,
    /// Live records and ledger items; `None` when they cannot be read.
    counts: Option<(usize, usize)>,
}

fn probe(name: &BrainName, p: &brain_store::Partition) -> Probe {
    let counts = p
        .live_entity_count()
        .and_then(|records| Ok((records, p.ledger().count()?)));
    if let Err(e) = &counts {
        tracing::warn!(brain = %name, error = %e, "discover cannot count partition");
    }
    Probe {
        kind: p
            .partition_kind()
            .ok()
            .filter(|k| *k != brain_store::partition::PartitionKind::Plain),
        counts: counts.ok(),
    }
}

pub async fn discover(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: DiscoverArgs = parse_args(args)?;
    if let Some(t) = a.attach {
        if !(0.0..=1.0).contains(&t) {
            return Err(refuse(format!("attach threshold {t} must be in [0, 1]")));
        }
    }
    if a.rescan {
        let report = state.catalog.rescan(&state.home.brains_dir())?;
        if !report.skipped.is_empty() {
            tracing::warn!(skipped = ?report.skipped, "rescan skipped unopenable partitions");
        }
    }
    let entries = state.catalog.list()?;
    let (mapped, context) = match (&a.query, &a.cwd) {
        (Some(q), _) if !q.trim().is_empty() => (
            a.cwd.as_deref().and_then(discover_cwd_brain),
            Some(q.clone()),
        ),
        (_, Some(cwd)) => {
            let (m, c) = cwd_context(cwd);
            (m, Some(c))
        }
        _ => (None, None),
    };
    let mapped = mapped.map(|m| parse_name(state, &m)).transpose()?;
    if a.attach.is_some() && context.is_none() {
        return Err(refuse(
            "attach ranks against a query or a cwd: pass one of them",
        ));
    }

    // Rank: one query embedding, one batch of description embeddings.
    // Failures isolate per description: a partition whose text the
    // embedder refuses is left unscored and ranks last, and only a
    // failure of the query or of every description fails the ranking.
    let mut scores: Vec<Option<f32>> = vec![None; entries.len()];
    let mut ranking_error = None;
    if let Some(ctx) = &context {
        let texts: Vec<String> = entries.iter().map(rank_text).collect();
        let ranked = async {
            let q = state.embedder.embed_query(ctx).await?;
            let docs = brain_embed::write::embed_dense(state.embedder.as_ref(), &texts).await;
            if !docs.is_empty() && docs.iter().all(Result::is_err) {
                return Err(docs.into_iter().find_map(Result::err).expect("non-empty"));
            }
            Ok::<_, brain_embed::EmbedError>(
                docs.into_iter()
                    .map(|d| d.ok().map(|d| cosine(&q, &d)))
                    .collect::<Vec<_>>(),
            )
        };
        match ranked.await {
            Ok(s) => scores = s,
            Err(e) if a.attach.is_some() => {
                return Err(refuse(format!("cannot rank partitions to attach: {e}")))
            }
            Err(e) => ranking_error = Some(e.to_string()),
        }
    }
    let always = BrainName::parse(ALWAYS).expect("valid");
    let mut order: Vec<usize> = (0..entries.len()).collect();
    if context.is_some() {
        order.sort_by(|&i, &j| {
            let (si, sj) = (scores[i].unwrap_or(f32::MIN), scores[j].unwrap_or(f32::MIN));
            sj.total_cmp(&si)
                .then(entries[i].name.cmp(&entries[j].name))
        });
    }
    // Counts and the D3 space/bundle kind come from the partition itself:
    // the shared handle when the brain is open, a fresh open otherwise.
    // The catalog carries no kind column (it stays a rebuildable summary,
    // the manifest stays authoritative) and its counts date from its last
    // scan, so they are reported, dated, only when the partition cannot
    // be read.
    let open: std::collections::HashMap<_, _> = state.open_brains().await.into_iter().collect();
    let probes: Vec<Probe> = entries
        .iter()
        .map(|b| match open.get(&b.name) {
            Some(handle) => probe(&b.name, &handle.partition),
            None => match brain_store::Partition::open_in(&state.home.brains_dir(), &b.path) {
                Ok(p) => probe(&b.name, &p),
                Err(e) => {
                    tracing::warn!(brain = %b.name, error = %e, "discover cannot open partition");
                    Probe::default()
                }
            },
        })
        .collect();
    let brains: Vec<Value> = order
        .iter()
        .map(|&i| {
            let b = &entries[i];
            let (records, items) = probes[i].counts.unwrap_or((b.record_count, b.item_count));
            let mut v = json!({
                "name": b.name,
                "canonical": b.name.canonical(&b.origin).ok(),
                "origin": { "user": b.origin.user, "host": b.origin.host },
                "description": b.description,
                "parent": b.parent,
                "pinned": b.pinned,
                "model": b.model,
                "records": records,
                "items": items,
            });
            if probes[i].counts.is_none() {
                v["counts_as_of"] = json!(b.last_scan_at);
            }
            if let Some(s) = scores[i] {
                v["score"] = json!(s);
            }
            if b.name.starts_with(&always) {
                v["always"] = json!(true);
            }
            if mapped.as_ref() == Some(&b.name) {
                v["mapped"] = json!(true);
            }
            match &probes[i].kind {
                Some(brain_store::partition::PartitionKind::Space) => {
                    v["kind"] = json!("space");
                }
                Some(brain_store::partition::PartitionKind::Bundle { space }) => {
                    v["kind"] = json!("bundle");
                    v["space"] = json!(space.to_string());
                }
                _ => {}
            }
            v
        })
        .collect();
    let mut out = json!({ "brains": brains });
    if a.agents {
        // Opt-in only: default discover output is unchanged.
        let roster = state.roster_at(chrono::Utc::now())?;
        out["agents"] = Value::Array(roster.iter().map(roster_json).collect());
        out["session_ttl_secs"] = json!(state.config.daemon.session_ttl_secs);
        // The CALLING session's restore status — a read-only sample
        // (no registration, no scope write, so an expired session
        // stays expired) that a resuming client takes BEFORE its first
        // scope-dependent call (item 65 F7).
        out["session"] = json!({
            "id": session_id,
            "restored": restored_label(state.restore_status(session_id)?),
        });
    }
    if context.is_some() {
        out["ranked_by"] = json!(
            if a.query.as_deref().is_some_and(|q| !q.trim().is_empty()) {
                "query"
            } else {
                "cwd"
            }
        );
    }
    if let Some(e) = ranking_error {
        out["ranking_error"] = json!(e);
    }
    if let Some(threshold) = a.attach {
        // Above the threshold, plus the cwd-mapped project brain, plus
        // skills/ — a subscription, so it holds even before it exists.
        let mut names: Vec<String> = order
            .iter()
            .filter(|&&i| scores[i].is_some_and(|s| s >= threshold))
            .map(|&i| entries[i].name.to_string())
            .collect();
        if let Some(m) = &mapped {
            if !names.contains(&m.to_string()) {
                names.push(m.to_string());
            }
        }
        names.push(format!("{ALWAYS}/"));
        out["attached"] = attach(state, session_id, json!({ "brains": names })).await?;
    }
    Ok(out)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    /// Brain to delete.
    brain: String,
    /// Must echo the brain name exactly.
    confirm: String,
}

#[cfg(test)]
type AfterOpenPause = std::collections::BTreeMap<
    String,
    (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ),
>;

#[cfg(test)]
static AFTER_OPEN_PAUSE: std::sync::Mutex<AfterOpenPause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one session's next attach; returns
/// (fires once that attach is paused, release to resume it). Pauses
/// are keyed BY SESSION ID: installing or consuming one session's
/// pause never overwrites or drops another's, so parallel tests
/// driving different sessions cannot interfere (turn-6).
#[cfg(test)]
fn install_after_open_pause(
    session_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (expanded_tx, expanded_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = AFTER_OPEN_PAUSE
        .lock()
        .unwrap()
        .insert(session_id.to_string(), (expanded_tx, resume_rx));
    assert!(
        prior.is_none(),
        "an after-open pause is already installed for {session_id}"
    );
    (expanded_rx, resume_tx)
}

/// One-shot test seam: pause one named session's attach after its
/// opens, so a test can complete a delete (or an `end`) before the
/// commit. Removes ONLY the matching session's entry.
#[cfg(test)]
async fn run_after_open_pause(session_id: &str) {
    let pair = AFTER_OPEN_PAUSE.lock().unwrap().remove(session_id);
    if let Some((expanded, resume)) = pair {
        let _ = expanded.send(());
        let _ = resume.await;
    }
}

pub async fn delete(state: &AppState, _session_id: &str, args: Value) -> Result<Value> {
    let a: DeleteArgs = parse_args(args)?;
    let name = parse_name(state, &a.brain)?;
    if a.confirm != a.brain {
        return Err(refuse(format!(
            "delete refused: confirm must echo the brain name {:?} exactly",
            a.brain
        )));
    }
    state.delete_brain(&name).await?;
    Ok(json!({ "deleted": name }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::{AttachmentState, BraindHome, RegisterAgent, Registry, SessionState};
    use chrono::{Duration as ChronoDuration, Utc};

    fn open_state(home: &std::path::Path) -> Arc<AppState> {
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = crate::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
    }

    // Turn-5 (1): `Registry::end` commits DURING a labelled attach
    // (after its opens, before its session commit) while the session
    // is still cached. The resumed session must rebuild its scope
    // (cursor + subscriptions preserved, old attachments/write
    // target cleared unless explicitly re-requested) under the SAME
    // agent_id — a cache hit must not carry the pre-end target in.
    #[tokio::test(flavor = "multi_thread")]
    async fn end_during_labelled_attach_rebuilds_cached_scope() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("alpha").unwrap();
        st.create_brain(&alpha, "x").await.unwrap();
        let first = attach(
            &st,
            "sess-end-race",
            json!({ "brains": ["alpha"], "write": "alpha",
                    "agent": { "harness": "muse", "subscriptions": ["bus/"] } }),
        )
        .await
        .unwrap();
        let agent_id = first["agent"]["agent_id"].as_str().unwrap().to_string();
        st.update_session("sess-end-race", |s| {
            s.cursor_blob = Some(vec![9, 8, 7]);
        })
        .unwrap();
        assert_eq!(
            st.session("sess-end-race").write_target,
            Some(alpha.clone())
        );

        // Round 1: agent-only labelled attach, ended mid-request.
        let (expanded_rx, resume_tx) = install_after_open_pause("sess-end-race");
        let st2 = st.clone();
        let task = tokio::spawn(async move {
            attach(
                &st2,
                "sess-end-race",
                json!({ "agent": { "harness": "muse2" } }),
            )
            .await
        });
        expanded_rx.await.expect("attach paused after opens");
        st.registry.end(&agent_id, chrono::Utc::now()).unwrap();
        let _ = resume_tx.send(());
        let resumed = task.await.unwrap().expect("labelled resume succeeds");
        assert_eq!(resumed["agent"]["agent_id"], agent_id, "same agent_id");
        assert_eq!(
            resumed["write"],
            Value::Null,
            "old target cleared: {resumed}"
        );
        assert_eq!(
            resumed["attached"],
            json!([]),
            "old scope cleared: {resumed}"
        );
        assert_eq!(resumed["agent"]["subscriptions"], json!(["bus/"]));
        let s = st.session("sess-end-race");
        assert!(s.write_target.is_none() && s.attachments.is_empty());
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
        assert_eq!(s.subscriptions, ["bus/"]);
        let durable = st
            .registry
            .restore("sess-end-race")
            .unwrap()
            .expect("durable row");
        assert_eq!(durable.agent.as_ref().unwrap().ended_at, None);
        let durable_state = durable.state.expect("durable state");
        assert!(durable_state.write_target.is_none());
        assert!(durable_state.attachments.is_empty());
        assert_eq!(durable_state.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));

        // Round 2: explicitly re-requested in the resuming attach,
        // the same brain + write target DO bind.
        attach(
            &st,
            "sess-end-race",
            json!({ "brains": ["alpha"], "write": "alpha",
                    "agent": { "harness": "muse" } }),
        )
        .await
        .unwrap();
        let (expanded_rx, resume_tx) = install_after_open_pause("sess-end-race");
        let st2 = st.clone();
        let task = tokio::spawn(async move {
            attach(
                &st2,
                "sess-end-race",
                json!({ "brains": ["alpha"], "write": "alpha",
                        "agent": { "harness": "muse2" } }),
            )
            .await
        });
        expanded_rx.await.expect("attach paused after opens");
        st.registry.end(&agent_id, chrono::Utc::now()).unwrap();
        let _ = resume_tx.send(());
        let resumed = task.await.unwrap().expect("labelled resume succeeds");
        assert_eq!(resumed["agent"]["agent_id"], agent_id);
        assert_eq!(
            resumed["write"], "alpha",
            "explicit write re-binds: {resumed}"
        );
        assert_eq!(resumed["attached"], json!(["alpha"]));
        let s = st.session("sess-end-race");
        assert_eq!(s.write_target, Some(alpha.clone()));
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));

        // Round 3 (turn-6): a PARTIAL re-request — a new brain beta
        // plus the OLD write target alpha. The pre-check accepts the
        // cached alpha attachment, but the `end` that commits
        // mid-request means the rebuilt seed no longer covers alpha.
        // The coverage refusal must abort INSIDE the register+scope
        // transaction: the ended row, prior scope and labels, and
        // the register-event count all survive untouched (no resume).
        let beta = BrainName::parse("beta").unwrap();
        st.create_brain(&beta, "x").await.unwrap();
        let (expanded_rx, resume_tx) = install_after_open_pause("sess-end-race");
        let st2 = st.clone();
        let task = tokio::spawn(async move {
            attach(
                &st2,
                "sess-end-race",
                json!({ "brains": ["beta"], "write": "alpha",
                        "agent": { "harness": "muse3" } }),
            )
            .await
        });
        expanded_rx.await.expect("attach paused after opens");
        st.registry.end(&agent_id, chrono::Utc::now()).unwrap();
        let before = st
            .registry
            .restore("sess-end-race")
            .unwrap()
            .expect("durable row");
        let before_agent = before.agent.clone().expect("agent row");
        assert!(before_agent.ended_at.is_some(), "snapshot is ended");
        let before_state = before.state.clone().expect("durable state");
        let registers_before = st
            .registry
            .presence_events(&agent_id)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "register")
            .count();
        let _ = resume_tx.send(());
        let err = task
            .await
            .unwrap()
            .expect_err("uncovered write target must refuse");
        assert!(
            err.to_string()
                .contains("write target alpha is not attached"),
            "{err}"
        );
        let after = st
            .registry
            .restore("sess-end-race")
            .unwrap()
            .expect("durable row");
        let after_agent = after.agent.expect("agent row");
        assert_eq!(
            after_agent.ended_at, before_agent.ended_at,
            "refusal must not resume the ended agent"
        );
        assert_eq!(
            after_agent.harness, before_agent.harness,
            "refusal must not refresh the labels"
        );
        assert_eq!(
            after_agent.last_heartbeat_at, before_agent.last_heartbeat_at,
            "refusal must not freshen the heartbeat"
        );
        let after_state = after.state.expect("durable state");
        assert_eq!(
            after_state.attachments, before_state.attachments,
            "refusal must not persist the new scope"
        );
        assert_eq!(after_state.write_target, before_state.write_target);
        assert_eq!(after_state.cursor_blob, before_state.cursor_blob);
        assert_eq!(
            st.registry
                .presence_events(&agent_id)
                .unwrap()
                .iter()
                .filter(|e| e.kind == "register")
                .count(),
            registers_before,
            "refusal must not append a register event"
        );
        assert_eq!(
            st.restore_status("sess-end-race").unwrap(),
            crate::state::RestoreStatus::Expired,
            "refused attach leaves the session ended, not live"
        );

        // Round 4: from that same ended state, explicitly
        // re-requesting alpha + its write target still binds.
        let resumed = attach(
            &st,
            "sess-end-race",
            json!({ "brains": ["alpha"], "write": "alpha",
                    "agent": { "harness": "muse3" } }),
        )
        .await
        .expect("explicit re-request resumes");
        assert_eq!(resumed["agent"]["agent_id"], agent_id);
        assert_eq!(resumed["write"], "alpha");
        assert_eq!(
            resumed["attached"],
            json!(["alpha"]),
            "beta from the refused round never bound: {resumed}"
        );
        let s = st.session("sess-end-race");
        assert_eq!(s.write_target, Some(alpha.clone()));
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
    }

    // Turn-6 (2): two sessions' after-open pauses installed at the
    // same time must coexist — installing the second must neither
    // drop the first's sender nor steal its slot, and consuming one
    // (or probing an unknown id) must not disturb the other.
    #[tokio::test(flavor = "multi_thread")]
    async fn after_open_pauses_coexist_across_sessions() {
        let (a_expanded_rx, a_resume_tx) = install_after_open_pause("sess-pause-a");
        let (b_expanded_rx, b_resume_tx) = install_after_open_pause("sess-pause-b");

        let a_task = tokio::spawn(async { run_after_open_pause("sess-pause-a").await });
        let b_task = tokio::spawn(async { run_after_open_pause("sess-pause-b").await });
        a_expanded_rx
            .await
            .expect("first installed pause still fires after the second installs");
        b_expanded_rx.await.expect("second pause fires");
        // An unknown id is a no-op and removes nothing.
        run_after_open_pause("sess-pause-unknown").await;
        // Release in reverse install order; both complete.
        let _ = b_resume_tx.send(());
        let _ = a_resume_tx.send(());
        b_task.await.unwrap();
        a_task.await.unwrap();
    }

    // Turn-6 (1, non-labelled twin): the same fallible mutation
    // guards the plain path — a detach that lands between the
    // pre-check and the commit makes the write target uncovered,
    // and the refusal must persist/publish NOTHING from the attach
    // (the detach's own commit stands).
    #[tokio::test(flavor = "multi_thread")]
    async fn detach_during_unlabelled_attach_refusal_persists_nothing() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("alpha").unwrap(), "x")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("beta").unwrap(), "x")
            .await
            .unwrap();
        attach(
            &st,
            "sess-detach-race",
            json!({ "brains": ["alpha"], "write": "alpha" }),
        )
        .await
        .unwrap();

        let (expanded_rx, resume_tx) = install_after_open_pause("sess-detach-race");
        let st2 = st.clone();
        let task = tokio::spawn(async move {
            attach(
                &st2,
                "sess-detach-race",
                json!({ "brains": ["beta"], "write": "alpha" }),
            )
            .await
        });
        expanded_rx.await.expect("attach paused after opens");
        detach(&st, "sess-detach-race", json!({ "brains": ["alpha"] }))
            .await
            .unwrap();
        let _ = resume_tx.send(());
        let err = task
            .await
            .unwrap()
            .expect_err("uncovered write target must refuse");
        assert!(
            err.to_string()
                .contains("write target alpha is not attached"),
            "{err}"
        );
        let s = st.session("sess-detach-race");
        assert!(
            s.attachments.is_empty() && s.write_target.is_none(),
            "refused attach published nothing; detach stands: {s:?}"
        );
        let durable = st
            .registry
            .restore("sess-detach-race")
            .unwrap()
            .expect("durable row")
            .state
            .expect("durable state");
        assert!(durable.attachments.is_empty() && durable.write_target.is_none());
    }

    // Turn-4 (3): prefix expansion opened the write target, then a
    // delete completes before the commit — the attach must refuse
    // instead of rebinding the deleted name as a future target.
    #[tokio::test(flavor = "multi_thread")]
    async fn prefix_attach_refuses_target_deleted_after_expansion_opened_it() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let victim = BrainName::parse("plan/foo").unwrap();
        st.create_brain(&victim, "x").await.unwrap();

        let (expanded_rx, resume_tx) = install_after_open_pause("sess-prefix-race");

        let st2 = st.clone();
        let task = tokio::spawn(async move {
            attach(
                &st2,
                "sess-prefix-race",
                json!({ "brains": ["plan/"], "write": "plan/foo" }),
            )
            .await
        });
        expanded_rx.await.expect("attach paused after prefix opens");
        st.delete_brain(&victim).await.unwrap();
        let _ = resume_tx.send(());
        let result = task.await.unwrap();
        assert!(
            result.is_err(),
            "attach must refuse a prefix-opened target deleted mid-attach: {result:?}"
        );
        assert!(st.session("sess-prefix-race").write_target.is_none());
        assert!(st.registry.restore("sess-prefix-race").unwrap().is_none());
    }

    /// Inject a retained-but-expired registered session directly
    /// into the registry (backdated heartbeat + state write, past
    /// the 24h TTL) BEFORE the AppState opens, like state.rs tests.
    fn seed_expired(home: &std::path::Path, session_id: &str) {
        let old = Utc::now() - ChronoDuration::hours(25);
        let reg = Registry::open(&home.join("registry.sqlite")).unwrap();
        reg.register(
            &RegisterAgent {
                session_id: session_id.into(),
                harness: Some("muse".into()),
                ..Default::default()
            },
            old,
        )
        .unwrap();
        reg.upsert_state(&SessionState {
            session_id: session_id.into(),
            attachments: vec![AttachmentState {
                spec: NameSpec::parse("alpha").unwrap(),
                window: None,
            }],
            write_target: Some(BrainName::parse("alpha").unwrap()),
            subscriptions: vec!["bus/".into()],
            cursor_blob: Some(vec![9, 8, 7]),
            updated_at: old,
        })
        .unwrap();
    }

    // T4b (item 31) (a): the agent ack carries the restore status
    // sampled BEFORE the registration commit — fresh for a
    // never-seen id, live for an in-memory id (target intact),
    // expired for a retained past-TTL id (scope cleared, write null,
    // cursor/subscriptions still merged, loud notice). A legacy
    // no-agent ack stays exactly {attached, write}.
    #[tokio::test]
    async fn agent_ack_reports_fresh_live_expired_and_legacy_unchanged() {
        let home = tempfile::tempdir().unwrap();
        seed_expired(home.path(), "sess-expired");
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("alpha").unwrap(), "x")
            .await
            .unwrap();
        assert_eq!(
            st.restore_status("sess-expired").unwrap(),
            crate::state::RestoreStatus::Expired,
            "precondition: the seeded id is expired, not live"
        );

        // Fresh: a never-seen id.
        let fresh = attach(&st, "sess-fresh", json!({ "agent": { "harness": "muse" } }))
            .await
            .unwrap();
        assert_eq!(fresh["agent"]["restored"], "fresh", "{fresh}");
        assert!(
            fresh["agent"].get("notice").is_none(),
            "no notice on fresh: {fresh}"
        );

        // Live: the same id again — in memory, write target intact.
        attach(
            &st,
            "sess-live",
            json!({ "brains": ["alpha"], "write": "alpha",
                    "agent": { "harness": "muse" } }),
        )
        .await
        .unwrap();
        let live = attach(&st, "sess-live", json!({ "agent": { "harness": "muse" } }))
            .await
            .unwrap();
        assert_eq!(live["agent"]["restored"], "live", "{live}");
        assert_eq!(live["write"], "alpha", "live target intact: {live}");
        assert_eq!(live["attached"], json!(["alpha"]));
        assert!(live["agent"].get("notice").is_none(), "{live}");

        // Expired: retained row past TTL. The registration commit
        // must not mask it as fresh — the status is sampled before.
        let expired = attach(
            &st,
            "sess-expired",
            json!({ "agent": { "harness": "muse" } }),
        )
        .await
        .unwrap();
        assert_eq!(expired["agent"]["restored"], "expired", "{expired}");
        let notice = expired["agent"]["notice"].as_str().expect("loud notice");
        assert!(
            notice.contains("expired") && notice.contains("re-attach"),
            "notice names the rebuild: {notice}"
        );
        assert_eq!(
            expired["write"],
            Value::Null,
            "expired target NOT silently restored: {expired}"
        );
        assert_eq!(expired["attached"], json!([]), "{expired}");
        assert_eq!(
            expired["agent"]["subscriptions"],
            json!(["bus/"]),
            "retained subscriptions merge: {expired}"
        );
        assert_eq!(
            st.session("sess-expired").cursor_blob.as_deref(),
            Some(&[9u8, 8, 7][..]),
            "retained cursor merges"
        );

        // Legacy: no agent intake, ack is exactly {attached, write}.
        let legacy = attach(
            &st,
            "sess-legacy",
            json!({ "brains": ["alpha"], "write": "alpha" }),
        )
        .await
        .unwrap();
        let mut keys: Vec<&str> = legacy
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["attached", "write"], "{legacy}");
        assert_eq!(legacy, json!({ "attached": ["alpha"], "write": "alpha" }));
    }

    // T4b (b): an ended agent id refuses an ordinary (no-agent)
    // attach with SessionEnded and stays Expired; the explicit
    // agent re-register is the resume path and reports expired —
    // never fresh.
    #[tokio::test]
    async fn ended_agent_refuses_ordinary_attach_until_agent_reregister() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("alpha").unwrap(), "x")
            .await
            .unwrap();
        let first = attach(
            &st,
            "sess-ended",
            json!({ "brains": ["alpha"], "write": "alpha",
                    "agent": { "harness": "muse" } }),
        )
        .await
        .unwrap();
        let agent_id = first["agent"]["agent_id"].as_str().unwrap().to_string();
        st.registry.end(&agent_id, Utc::now()).unwrap();

        let err = attach(
            &st,
            "sess-ended",
            json!({ "brains": ["alpha"], "write": "alpha" }),
        )
        .await
        .expect_err("ended id must refuse an ordinary attach");
        assert!(err.to_string().contains("has ended"), "{err}");
        assert_eq!(
            st.restore_status("sess-ended").unwrap(),
            crate::state::RestoreStatus::Expired,
            "refusal leaves the ended id expired, not fresh"
        );

        let resumed = attach(&st, "sess-ended", json!({ "agent": { "harness": "muse" } }))
            .await
            .expect("explicit agent re-register resumes");
        assert_eq!(resumed["agent"]["agent_id"], agent_id);
        assert_eq!(
            resumed["agent"]["restored"], "expired",
            "ended is surfaced as expired, never masked as fresh: {resumed}"
        );
        assert_eq!(resumed["write"], Value::Null, "{resumed}");
        let durable = st
            .registry
            .restore("sess-ended")
            .unwrap()
            .expect("durable row");
        assert_eq!(
            durable.agent.unwrap().ended_at,
            None,
            "re-register clears ended_at"
        );
    }

    // T4b ordering hazard: an unreadable registry row is unknown
    // state — the agent attach refuses rather than reporting fresh.
    #[tokio::test]
    async fn agent_attach_refuses_on_unknown_restore_state() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        {
            let conn = rusqlite::Connection::open(home.path().join("registry.sqlite")).unwrap();
            conn.execute(
                "INSERT INTO session_state (session_id, attachments_json, updated_at) \
                 VALUES ('sess-bad', 'not json', ?1)",
                [Utc::now().to_rfc3339()],
            )
            .unwrap();
        }
        let err = attach(&st, "sess-bad", json!({ "agent": { "harness": "muse" } }))
            .await
            .expect_err("unknown restore state must refuse, never report fresh");
        assert!(!err.to_string().is_empty(), "{err}");
        assert!(
            st.registry
                .roster_rows()
                .unwrap()
                .iter()
                .all(|a| a.session_id != "sess-bad"),
            "refusal registered nothing"
        );
    }
}
