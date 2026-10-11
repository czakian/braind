//! think — search over the merged space, or follow one typed pointer (DESIGN-v1 §8.2, §8.5).

use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "think",
            "Search the session's merged space (query mode) or follow one pointer (ref mode). Results are typed pointers (ref, source, follow hint, leads) with a source-specific payload.",
            ThinkArgs,
            think
        ),
    ]
}

// ── think (search mode + ref/expand mode) ───────────────────────────────

#[derive(Deserialize, Default, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ThinkFilter {
    #[serde(default)]
    /// Record kind.
    kind: Option<String>,
    #[serde(default)]
    /// Taxonomy paths; parents match subtrees.
    topics: Vec<String>,
    #[serde(default)]
    /// Free-form tags.
    tags: Vec<String>,
    #[serde(default)]
    /// Minimum record confidence.
    min_confidence: Option<f32>,
    /// Window override in days for THIS query; 0 = unbounded.
    #[serde(default)]
    /// Window override in days for THIS query; 0 = unbounded.
    window: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ThinkArgs {
    #[serde(default)]
    /// Search query (search mode).
    query: Option<String>,
    #[serde(default)]
    /// Pointer to follow (follow mode): brain:entity (record), brain:entity#n or #a-b (chunk / exact range), brain:items:<id> or brain:<collection>:<key> (row).
    r#ref: Option<String>,
    #[serde(default)]
    /// Follow view — records/chunks: context (default for a chunk) | section | outline | record (default for a record) | evidence | chain; rows: row.
    view: Option<String>,
    #[serde(default)]
    /// Page size (results per page).
    n: Option<usize>,
    #[serde(default)]
    /// Explicit search set — names or prefixes (overrides the session attach set).
    brains: Vec<String>,
    #[serde(default)]
    /// Record filters (search mode).
    filter: ThinkFilter,
    #[serde(default)]
    /// Token budget for the page.
    budget_tokens: Option<usize>,
    #[serde(default)]
    /// Rank / cursor offset for paging.
    offset: usize,
    #[serde(default)]
    /// Brain to report focus telemetry for.
    focus: Option<String>,
    /// Follow-mode navigation (§8.5): neighbors around a chunk pointer.
    #[serde(default)]
    /// Context view: chunks before the focus (default 2).
    before: Option<usize>,
    #[serde(default)]
    /// Context view: chunks after the focus (default 2).
    after: Option<usize>,
    /// Follow-mode `section` view: a breadcrumb substring.
    #[serde(default)]
    /// Section view: a breadcrumb substring.
    section: Option<String>,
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
    if a.before.is_some() || a.after.is_some() || a.section.is_some() {
        return Err(refuse(
            "before / after / section apply to follow mode (pass ref), not search",
        ));
    }
    let session = state.session(session_id);
    let set = resolve_read_set(state, &session, Some(&a.brains)).await?;

    let query_override = a.filter.window.map(|w| if w == 0 { None } else { Some(w) });
    let stores: Vec<AttachedBrain<'_>> = set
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
            AttachedBrain {
                brain: name.clone(),
                canonical: brain.canonical.clone(),
                partition: &brain.partition,
                knowledge: &brain.knowledge,
                window_floor: floor,
            }
        })
        .collect();

    let focus_brain = a
        .focus
        .as_deref()
        .map(|f| parse_name(state, f))
        .transpose()?;
    let resp = think_over(
        &stores,
        state.embedder.as_ref(),
        state.encoder.as_ref(),
        &SearchArgs {
            query: a.query.unwrap_or_default(),
            n: a.n,
            kind: a.filter.kind.clone(),
            topics: a.filter.topics.clone(),
            tags: a.filter.tags.clone(),
            min_confidence: a.filter.min_confidence,
            budget_tokens: a.budget_tokens,
            offset: a.offset,
            focus_brain,
        },
    )
    .await?;
    serde_json::to_value(&resp).map_err(|e| refuse(e.to_string()))
}

/// Follow mode: one `follow` dispatching on the pointer's source (§9) —
/// record/evidence/chain/outline/context/section for records and chunks,
/// row for ledger rows.
async fn think_expand(state: &AppState, _session_id: &str, a: ThinkArgs) -> Result<Value> {
    let pointer = parse_ref(state, a.r#ref.as_deref().unwrap_or_default())?;
    let brain = state.brain(pointer.brain()).await?;
    let attached = AttachedBrain {
        brain: pointer.brain().clone(),
        canonical: brain.canonical.clone(),
        partition: &brain.partition,
        knowledge: &brain.knowledge,
        window_floor: None,
    };
    let defaults = FollowOpts::default();
    let opts = FollowOpts {
        before: a.before.unwrap_or(defaults.before),
        after: a.after.unwrap_or(defaults.after),
        section: a.section.clone(),
        budget_tokens: a.budget_tokens,
        offset: a.offset,
    };
    Ok(follow(&attached, &pointer, a.view.as_deref(), &opts).await?)
}
