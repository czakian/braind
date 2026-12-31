//! View descriptors on the daemon side (DESIGN-v1 §8.3): the runner that
//! takes a view's query to the partition it names, the write-time checks
//! a `view` record's query passes, and the descriptors generated when a
//! ledger or a collection comes into being — so "/think what is the state
//! of plan/foo" works on day one, before anyone writes a view by hand.

use brain_core::standards::BODY_CAP_TOKENS;
use brain_core::ViewQuery;
use brain_search::ViewRunner;
use brain_store::{CollectionSchema, FieldKind, QueryResult};

use super::learn::{build_chunk_rows, embed_chunks};
use super::*;

/// The wall clock a view's write-time trial run gets.
const TRIAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// Tag every generated descriptor carries.
pub(super) const DESCRIPTOR_TAG: &str = "descriptor";
/// Columns a generated collection query shows besides key and updated_at.
const DESCRIPTOR_FIELDS: usize = 6;

/// The daemon's [`ViewRunner`]: canonical names resolve through this
/// host's origin to an open partition — attached or not, since the access
/// was configured when the view was learned (§9) — and the preview runs
/// off the async workers, like `braind:query`.
pub(crate) struct DaemonViews<'a>(pub &'a AppState);

#[async_trait::async_trait]
impl ViewRunner for DaemonViews<'_> {
    fn localize(&self, canonical: &BrainName) -> BrainName {
        canonical.localize(&self.0.origin)
    }

    async fn preview(
        &self,
        canonical: &BrainName,
        sql: &str,
        params: &[Value],
        rows: usize,
        bytes: usize,
    ) -> brain_search::Result<QueryResult> {
        let local = canonical.localize(&self.0.origin);
        let brain = self.0.brain(&local).await?;
        let (sql, params) = (sql.to_string(), params.to_vec());
        tokio::task::spawn_blocking(move || {
            brain.partition.query_preview(
                &sql,
                &params,
                rows,
                bytes,
                brain_search::bridges::view::PREVIEW_TIMEOUT,
            )
        })
        .await
        .map_err(|e| SearchError::Invalid(format!("view query task failed: {e}")))?
        .map_err(SearchError::from)
    }
}

/// Validate a `view` record's query for a write into `owner` and return
/// what `records.query` stores: the target defaults to the owner, must be
/// a brain on this host, is persisted under its CANONICAL name (§2), and
/// the query must actually run — a descriptor whose query never reads is
/// refused at learn, not discovered broken at think.
pub(super) async fn stored_view_query(
    state: &AppState,
    owner: &BrainName,
    q: &ViewQuery,
) -> Result<String> {
    q.check().map_err(refuse)?;
    let target = match &q.brain {
        Some(b) => parse_name(state, b)?,
        None => owner.clone(),
    };
    let brain = state
        .brain(&target)
        .await
        .map_err(|e| refuse(format!("view query brain {target}: {e}")))?;
    let (sql, params, trial) = (q.sql.clone(), q.params.clone(), brain.clone());
    tokio::task::spawn_blocking(move || {
        trial
            .partition
            .query_preview(&sql, &params, 1, 4096, TRIAL_TIMEOUT)
    })
    .await
    .map_err(|e| refuse(format!("view query task failed: {e}")))?
    .map_err(|e| refuse(format!("view query does not run against {target}: {e}")))?;
    let stored = ViewQuery {
        brain: Some(brain.canonical.to_string()),
        ..q.clone()
    };
    serde_json::to_string(&stored).map_err(|e| refuse(e.to_string()))
}

/// Publish one generated descriptor into `brain` (its own data's home),
/// unless a current record already carries the title. Seed tier: windows
/// never age a descriptor out. The caller holds the brain's write lock.
/// Never fails the write that triggered it — the outcome is reported.
async fn publish_descriptor(
    state: &AppState,
    brain: &OpenBrain,
    title: String,
    body: String,
    query: ViewQuery,
) -> &'static str {
    let attempt = async {
        if super::learn::title_holder(brain, &title).await?.is_some() {
            return Ok("exists");
        }
        let stored = stored_view_query(state, &brain.name, &query).await?;
        let embedded = embed_chunks(state, &title, &body, Kind::View).await?;
        let record = RecordRow {
            entity_id: ulid::Ulid::new().to_string(),
            version_id: ulid::Ulid::new().to_string(),
            rev: 0,
            created_at: now_ts(),
            kind: "view".into(),
            tier: "seed".into(),
            title,
            body,
            topics: vec![],
            tags: vec![DESCRIPTOR_TAG.to_string()],
            confidence: 1.0,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin:
                json!({ "host": state.origin.host, "user": state.origin.user, "actor": "braind" })
                    .to_string(),
            tombstone: false,
            reason: None,
            query: Some(stored),
        };
        let chunks = build_chunk_rows(&record, embedded);
        let unembedded = chunks.iter().any(|c| c.dense.is_none());
        brain_store::publish(&brain.partition, &brain.knowledge, record, chunks).await?;
        if unembedded {
            brain.unembedded_dirty.mark();
        }
        Ok::<_, ToolError>("created")
    };
    match attempt.await {
        Ok(outcome) => outcome,
        Err(e) => {
            tracing::warn!(brain = %brain.name, error = %e, "descriptor generation failed");
            "failed"
        }
    }
}

/// Fit `head + prose + tail` inside the data-standards cap, priced
/// with the corrected accounting `standards::check` enforces (M1:
/// the old `BODY_CAP_TOKENS * 4` char room let CJK/JSON-priced bodies
/// past the cap). The prose is cut once to the legacy char room, then
/// trimmed by counted excess until the whole body fits; the counted
/// trim is monotone, so it terminates. `None` when the fixed text
/// alone does not fit — the caller shortens it.
fn within_cap(head: &str, prose: &str, tail: &str) -> Option<String> {
    use brain_core::chunk::TokenCounter;
    let fixed = head.chars().count() + tail.chars().count();
    let room = (BODY_CAP_TOKENS * 4).checked_sub(fixed)?;
    let prose = prose.trim();
    let initial = prose.chars().count().min(room);
    let build = |take: usize| -> String {
        let cut: String = if take == 0 || take >= prose.chars().count() {
            prose.chars().take(take).collect()
        } else {
            format!(
                "{}…",
                prose
                    .chars()
                    .take(take.saturating_sub(1))
                    .collect::<String>()
            )
        };
        format!("{head}{cut}{tail}")
    };
    let fits = |take: usize| TokenCounter::count_accounted(&build(take)) <= BODY_CAP_TOKENS;
    if !fits(0) {
        return None;
    }
    // Counted pricing is monotone in the cut length (whole-string
    // feature markers can make a single step jump far past the cap,
    // so step-subtraction overshoots; binary search finds the
    // largest fitting cut instead).
    let (mut lo, mut hi) = (0usize, initial);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Some(build(lo))
}

/// The descriptor of a brain's ledger, generated with its first item.
pub(super) async fn describe_ledger(state: &AppState, brain: &OpenBrain) -> &'static str {
    let name = &brain.name;
    let title = format!("ledger of {name}");
    let body = format!(
        "The plan ledger of brain {name}: its tasks, their status and dependencies — the current \
         state of {name}. Items live in the items table (with item_deps, item_events, item_refs); \
         statuses are open, in_progress, blocked, done and dropped, and readiness is derived (open \
         with every dependency done). This view's query lists the work, active first. Fetch one \
         item with plan {{op: get, id}}, the frontier with plan {{op: list, ready: true}}, anything \
         else with braind:query."
    );
    let query = ViewQuery {
        brain: None,
        sql: "SELECT id, item_type, status, priority, title FROM items \
              ORDER BY CASE status WHEN 'in_progress' THEN 0 WHEN 'blocked' THEN 1 \
              WHEN 'open' THEN 2 WHEN 'done' THEN 3 ELSE 4 END, priority DESC, id"
            .into(),
        params: vec![],
    };
    publish_descriptor(state, brain, title, body, query).await
}

/// The descriptor of a declared collection, generated at `state declare`.
pub(super) async fn describe_collection(
    state: &AppState,
    brain: &OpenBrain,
    collection: &str,
    schema: &CollectionSchema,
    description: &str,
) -> &'static str {
    let name = &brain.name;
    let fields: Vec<String> = schema
        .fields
        .iter()
        .map(|f| {
            let mut traits = vec![format!("{:?}", f.kind).to_lowercase()];
            if f.indexed {
                traits.push("indexed".into());
            }
            if f.project {
                traits.push("searchable".into());
            }
            format!("{} ({})", f.name, traits.join(", "))
        })
        .collect();
    let head = format!("The {collection} collection in brain {name}: ");
    let tail = |listed: usize| {
        let more = if listed < fields.len() { ", …" } else { "" };
        format!(
            "\n\nDocuments are keyed by `key`; fields: {}{more}. This view's query lists the current \
             documents, newest first. Read one with think {{ref: \"{name}:{collection}:<key>\"}}; filter \
             with state {{op: list, collection: \"{collection}\", where}} or think {{where: \
             {{collection: \"{collection}\"}}}}; anything else with braind:query.",
            fields[..listed].join(", ")
        )
    };
    // List as many fields as fit beside the fixed text; the description
    // takes the room that is left. Listing none always fits: names are
    // bounded segments.
    let Some(body) = (0..=fields.len())
        .rev()
        .find_map(|listed| within_cap(&head, description, &tail(listed)))
    else {
        tracing::warn!(brain = %name, collection, "descriptor text does not fit the body cap");
        return "failed";
    };
    // Names are validated segments: safe to inline as JSON paths and
    // quoted aliases. Text fields can be long, so the preview shows the
    // short-valued fields — or, failing those, the start of one text.
    let mut cols = vec!["key".to_string()];
    let short: Vec<&brain_store::FieldSpec> = schema
        .fields
        .iter()
        .filter(|f| f.kind != FieldKind::Text)
        .take(DESCRIPTOR_FIELDS)
        .collect();
    if short.is_empty() {
        if let Some(f) = schema.fields.first() {
            cols.push(format!(
                "substr(json_extract(body, '$.{0}'), 1, 120) AS \"{0}\"",
                f.name
            ));
        }
    } else {
        for f in short {
            cols.push(format!("json_extract(body, '$.{0}') AS \"{0}\"", f.name));
        }
    }
    cols.push("updated_at".into());
    let query = ViewQuery {
        brain: None,
        sql: format!(
            "SELECT {} FROM documents WHERE collection = ?1 ORDER BY updated_at DESC, key",
            cols.join(", ")
        ),
        params: vec![json!(collection)],
    };
    let title = format!("{collection} collection of {name}");
    publish_descriptor(state, brain, title, body, query).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_core::chunk::est_tokens;

    #[test]
    fn a_generated_body_fits_the_cap_in_one_cut() {
        let cap = BODY_CAP_TOKENS * 4;
        let fits = within_cap("head ", "short prose", " tail").unwrap();
        assert_eq!(fits, "head short prose tail");
        // Long prose is cut to the room the fixed text leaves.
        let long = "x".repeat(cap * 3);
        let cut = within_cap("head ", &long, " tail").unwrap();
        assert!(est_tokens(&cut) <= BODY_CAP_TOKENS, "{}", est_tokens(&cut));
        assert!(
            brain_core::chunk::TokenCounter::count_accounted(&cut) <= BODY_CAP_TOKENS,
            "{}",
            brain_core::chunk::TokenCounter::count_accounted(&cut)
        );
        assert!(cut.contains('…'));
        // CJK prose prices ~0.71 counted tokens/char: the char room
        // alone would pass it, the counted cap must still hold.
        let cjk = "向".repeat(cap);
        let cut = within_cap("head ", &cjk, " tail").unwrap();
        assert!(
            brain_core::chunk::TokenCounter::count_accounted(&cut) <= BODY_CAP_TOKENS,
            "{}",
            brain_core::chunk::TokenCounter::count_accounted(&cut)
        );
        // Fixed text past the cap is the caller's to shorten — never a
        // loop that cannot make progress.
        assert!(within_cap(&"h".repeat(cap), "p", "t").is_none());
        // Fixed text at the char ceiling but over the counted cap also
        // refuses (no prose room can rescue it) — corrected mode only;
        // legacy est pricing fits it exactly (cf. standards.rs legacy
        // branch), so dual-mode gates must branch here.
        if brain_core::chunk::AccountingMode::from_env()
            == brain_core::chunk::AccountingMode::LegacyEst
        {
            let exact = within_cap(&"h".repeat(cap - 1), "prose", "t").unwrap();
            assert_eq!(exact.chars().count(), cap);
        } else {
            assert!(within_cap(&"h".repeat(cap - 1), "prose", "t").is_none());
        }
    }
}
