//! attach / detach / discover / delete — the partition plane (DESIGN-v1 §8.2).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "attach",
            "Bind brain partitions (names or prefixes like plan/) to this session, composing its merged search space. create:true creates-then-attaches; write names the session's learn target.",
            AttachArgs,
            attach
        ),
        tool!("detach", "Unbind names or prefixes from this session.", DetachArgs, detach),
        tool!(
            "discover",
            "List registered brain partitions with manifest detail (name, canonical name, origin, counts); rescan rebuilds the catalog from disk.",
            DiscoverArgs,
            discover
        ),
        tool!(
            "delete",
            "Retire a partition: closes handles, removes its own stores (children survive), updates the catalog. confirm must echo the brain name.",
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
    /// Brain names (hierarchical: plan/foo) or prefix subscriptions with a trailing slash (plan/).
    brains: Vec<String>,
    #[serde(default)]
    /// Repo path for auto-discovery of the project brain (.braind/brain.toml).
    cwd: Option<String>,
    #[serde(default)]
    /// Discover and attach the cwd-mapped project brain.
    auto: bool,
    /// Per-attach window override in days; 0 = unbounded.
    #[serde(default)]
    /// Retrieval window override in days for these attachments; 0 = unbounded.
    window: Option<u32>,
    #[serde(default)]
    /// Create-then-attach named brains that do not exist yet (never a prefix).
    create: bool,
    #[serde(default)]
    /// The session's default learn target (must be covered by the attachments).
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
    if specs.is_empty() {
        return Err(refuse(
            "nothing to attach: name brains (or prefixes like plan/), or pass auto with a cwd that has a .braind/brain.toml marker",
        ));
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
    if let Some(w) = &write {
        let current = state.session(session_id);
        if !specs.iter().any(|sp| sp.covers(w)) && !current.covers(w) {
            return Err(write_target_refusal(w));
        }
    }

    for spec in &specs {
        match spec {
            NameSpec::Exact(name) => match state.brain(name).await {
                Ok(_) => {}
                Err(StoreError::NotAPartition(_)) | Err(StoreError::BrainNotFound(_))
                    if a.create =>
                {
                    state.create_brain(name, "").await?;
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
                // but everything it matches now must open.
                for name in state.catalog.expand_prefix(p)? {
                    state.brain(&name).await?;
                }
            }
        }
    }

    // ONE session update: attachments and the write target land together.
    // Explicit `write` wins; the auto-attach cwd default is conditional on
    // the write target being unset AT THIS INSTANT — deciding it from an
    // earlier snapshot let a concurrent explicit choice be clobbered.
    let mut union_ok = true;
    let session = state.update_session(session_id, |s| {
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
                // Re-checked under the session lock: a detach racing in
                // between the pre-check and here must not slip through.
                if s.covers(w) {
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
        return Err(write_target_refusal(write.as_ref().expect("checked")));
    }

    Ok(attachment_json(&session))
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
    });
    Ok(attachment_json(&session))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoverArgs {
    #[serde(default)]
    /// Substring filter on name/description (semantic ranking lands in P5).
    query: Option<String>,
    #[serde(default)]
    /// Rebuild the catalog from disk (how a copied-in partition appears).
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
                b.name.as_str().contains(q) || b.description.to_lowercase().contains(q)
            })
        })
        .map(|b| {
            json!({
                "name": b.name,
                "canonical": b.name.canonical(&b.origin).ok(),
                "origin": { "user": b.origin.user, "host": b.origin.host },
                "description": b.description,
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

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteArgs {
    /// Brain to delete.
    brain: String,
    /// Must echo the brain name exactly.
    confirm: String,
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
