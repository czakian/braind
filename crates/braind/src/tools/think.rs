//! think — search over the merged space, or follow one typed pointer (DESIGN-v1 §8.2, §8.5).

use super::descriptors::DaemonViews;
use super::*;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool!(
            "think",
            "Search attached brains (query/where) or follow one ref pointer; returns token-budgeted pointer envelopes.",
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
    /// Taxonomy paths (parents match subtrees).
    topics: Vec<String>,
    #[serde(default)]
    /// Free-form tags.
    tags: Vec<String>,
    #[serde(default)]
    /// Minimum record confidence.
    min_confidence: Option<f32>,
    // Window override in days for this query; 0 = unbounded.
    #[serde(default)]
    /// Window days; 0 = unbounded.
    window: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ThinkArgs {
    #[serde(default)]
    /// Search query (search mode).
    query: Option<String>,
    // Exact row selection: alone it is an exact newest-first query (no
    // embedding); with query the text ranks the selected rows. Records
    // are never returned under a where.
    #[serde(default)]
    /// Row selection (ledger or collection + filters).
    r#where: Option<brain_store::RowQuery>,
    #[serde(default)]
    /// Follow pointer: brain:entity, #n/#a-b, items:<id>, <coll>:<key>.
    r#ref: Option<String>,
    // Follow views by ref kind — chunk: context (default) | section |
    // outline; record: record (default) | evidence | chain | backlinks;
    // view: result (default) | record | evidence | chain | backlinks; row:
    // row.
    #[serde(default)]
    /// Follow view (by ref kind; see handler).
    view: Option<String>,
    #[serde(default)]
    /// Page size.
    n: Option<usize>,
    #[serde(default)]
    /// Search set (default: session attachments).
    brains: Vec<String>,
    #[serde(default)]
    /// Record filters (search mode).
    filter: ThinkFilter,
    #[serde(default)]
    /// Token budget for the page.
    budget_tokens: Option<usize>,
    #[serde(default)]
    /// Paging offset.
    offset: usize,
    #[serde(default)]
    /// Brain for focus telemetry.
    focus: Option<String>,
    // Follow-mode navigation (§8.5): neighbours around a chunk pointer.
    #[serde(default)]
    /// Chunks before the focus (default 2).
    before: Option<usize>,
    #[serde(default)]
    /// Chunks after the focus (default 2).
    after: Option<usize>,
    // Follow-mode `section` view: a breadcrumb substring.
    #[serde(default)]
    /// Section: breadcrumb substring.
    section: Option<String>,
    #[serde(default)]
    /// Follow: query_ref from a view envelope; verified on follow.
    query_ref: Option<String>,
    #[serde(default)]
    /// Point-in-time search (RFC3339).
    as_of: Option<String>,
}

pub async fn think(state: &AppState, session_id: &str, args: Value) -> Result<Value> {
    let a: ThinkArgs = parse_args(args)?;
    if a.r#ref.is_some() && a.as_of.is_some() {
        return Err(refuse(
            "as_of applies to search mode, not follow (pass ref)",
        ));
    }
    let searching = a.query.is_some() || a.r#where.is_some();
    match (searching, &a.r#ref) {
        (true, Some(_)) => Err(refuse(
            "pass query / where (search) OR ref (follow), not both",
        )),
        (false, None) => Err(refuse("pass query and/or where (search), or ref (follow)")),
        (true, None) => think_search(state, session_id, a).await,
        (false, Some(_)) => think_expand(state, session_id, a).await,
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
    if a.before.is_some() || a.after.is_some() || a.section.is_some() || a.query_ref.is_some() {
        return Err(refuse(
            "before / after / section / query_ref apply to follow mode (pass ref), not search",
        ));
    }
    if a.as_of.is_some() && a.filter.window.is_some() {
        return Err(refuse(
            "as_of does not compose with filter.window; drop one or the other",
        ));
    }
    let as_of = match &a.as_of {
        Some(s) => Some(
            chrono::DateTime::parse_from_rfc3339(s)
                .map(|t| t.with_timezone(&chrono::Utc))
                .map_err(|e| refuse(format!("malformed as_of timestamp {s:?}: {e}")))?,
        ),
        None => None,
    };
    if a.r#where.is_some() && a.filter.window.is_some() {
        return Err(refuse(
            "where selects rows; filter.window scopes records — pass one or the other",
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
        &DaemonViews(state),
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
            rows: a.r#where.clone(),
            sparse: brain_search::SparseMode::from_env().enabled(),
            blend: None,
            as_of,
            abstention: brain_search::AbstentionMode::from_env().enabled(),
        },
    )
    .await?;
    serde_json::to_value(&resp).map_err(|e| refuse(e.to_string()))
}

/// Follow mode: one `follow` dispatching on the pointer's source (§9) —
/// record/evidence/chain/backlinks/outline/context/section for records and
/// chunks, row for ledger rows. What cites a record is looked up in its own
/// brain and in the named (default: attached) ones; an attached brain that
/// cannot be opened is named in `unsearched` instead of refusing the read.
async fn think_expand(state: &AppState, session_id: &str, a: ThinkArgs) -> Result<Value> {
    let pointer = parse_ref(state, a.r#ref.as_deref().unwrap_or_default())?;
    let session = state.session(session_id);
    let (set, unsearched) = citing_set(state, &session, &a.brains, pointer.brain()).await?;
    let stores = attached(&set);
    let defaults = FollowOpts::default();
    let opts = FollowOpts {
        before: a.before.unwrap_or(defaults.before),
        after: a.after.unwrap_or(defaults.after),
        section: a.section.clone(),
        budget_tokens: a.budget_tokens,
        offset: a.offset,
        query_ref: a.query_ref.clone(),
    };
    let views = DaemonViews(state);
    let space = Space {
        stores: &stores,
        views: &views,
    };
    let mut out = follow(&space, 0, &pointer, a.view.as_deref(), &opts).await?;
    note_unsearched(&mut out, &unsearched);
    Ok(out)
}
