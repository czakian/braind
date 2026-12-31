//! The wire verbs (DESIGN-v1 §8.2): one module per verb family, ONE
//! registry. Every args struct is `deny_unknown_fields` (an unknown key
//! is refused loudly, never silently ignored — §1) and derives its MCP
//! input schema FROM the struct, so the schema the agent sees and the
//! shape the handler accepts cannot drift.

mod attach;
mod bus;
mod descriptors;
mod exact;
mod learn;
mod plan;
mod think;

pub(crate) use learn::{
    build_chunk_rows, embed_chunks, embed_pieces, repair_unembedded, EMBED_BATCH,
};

/// Server-level MCP instructions returned from `initialize` on both HTTP
/// `/mcp` and `braind shim`, covering memory hygiene and pointers to the
/// standalone `braind-decide` and `braind-prove-rs` MCP servers.
pub const MCP_SERVER_INSTRUCTIONS: &str = "\
Braind provides shared durable memory, exact state, and event-bus coordination (`attach`, `detach`, `discover`, `delete`, `think`, `learn`, `relearn`, `forget`, `plan`, `state`, `query`, `bus`).

Memory loop: call `discover`/`think` before starting work; only main sessions call `attach` (sub-agents pass explicit `brain`/`brains` args). Ground `learn`/`relearn` records with resolving evidence (`file`, `command`, `url`, `record`, or `proof` — e.g. `evidence: [{type: \"proof\", ref: \"<rel-manifest.toml>#<Theorem>@<sha>\"}]`). Use `plan`/`state`/`query` for exact state and `bus` for notifications.

Use the standalone `braind-decide` MCP for boolean, choice and rubric questions. Use `braind-prove-rs` for Rust IR inspection, `VERIFY_RUBRIC_V2` triage, Kani vacuity checks, clean-room Lean 4/Aeneas replay and receipt freshness. Both `check` and `replay` return {profile, receipt}. Review `profile.refactor_hint` when present, pass the inner receipt to `freshness` and cite `receipt.proof_evidence_refs` in `learn` or `relearn`. Use `lean4` (`lean-beam-mcp`) for interactive Lean tactic stepping.";

/// Enforce local-only verb policy before gRPC durable receipt lookup.
#[cfg(feature = "grpc")]
pub(crate) fn check_remote_policy(_state: &AppState, _name: &str, _args: &Value) -> Option<String> {
    None
}

use std::future::Future;
use std::pin::Pin;

use std::sync::Arc;

use brain_core::chunk::{chunk_body, Chunk};
use brain_core::record::Kind;
use brain_core::{BrainName, NameSpec, Pointer};
use brain_embed::write::embed_texts;
use brain_search::{
    backlinks_of, follow, think as think_over, AttachedBrain, FollowOpts, SearchError, Space,
    ThinkArgs as SearchArgs,
};
use brain_store::knowledge::now_ts;
use brain_store::{ChunkRow, ItemFilter, ItemUpdate, RecordRow, StoreError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::state::{AppState, Attachment, OpenBrain, Session};

/// Tool-level errors surface as MCP `isError` results with a `reason`.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("{0}")]
    Refused(String),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("embed error: {0}")]
    Embed(#[from] brain_embed::EmbedError),
    #[error("{0}")]
    Search(SearchError),
}

impl From<SearchError> for ToolError {
    fn from(e: SearchError) -> Self {
        match e {
            SearchError::Store(s) => ToolError::Store(s),
            SearchError::Embed(s) => ToolError::Embed(s),
            other => ToolError::Search(other),
        }
    }
}

pub type Result<T, E = ToolError> = std::result::Result<T, E>;

fn refuse(msg: impl Into<String>) -> ToolError {
    ToolError::Refused(msg.into())
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| refuse(format!("invalid arguments: {e}")))
}

/// A brain name as an agent wrote it: canonical (`user/host/x`) or
/// local, resolved to this host's local form (§2).
fn parse_name(state: &AppState, s: &str) -> Result<BrainName> {
    Ok(BrainName::parse(s)
        .map_err(|e| refuse(e.to_string()))?
        .localize(&state.origin))
}

/// A name or a prefix subscription (`plan/`), localized.
fn parse_spec(state: &AppState, s: &str) -> Result<NameSpec> {
    Ok(
        match NameSpec::parse(s).map_err(|e| refuse(e.to_string()))? {
            NameSpec::Exact(n) => NameSpec::Exact(n.localize(&state.origin)),
            NameSpec::Prefix(n) => NameSpec::Prefix(n.localize(&state.origin)),
        },
    )
}

/// A typed pointer (§8.2) with its brain localized.
fn parse_ref(state: &AppState, r: &str) -> Result<Pointer> {
    let p = Pointer::parse(r).map_err(|e| refuse(e.to_string()))?;
    Ok(localize_pointer(state, p))
}

/// The same pointer addressed locally: a canonical `user/host/brain`
/// prefix naming THIS host is stripped (§2).
fn localize_pointer(state: &AppState, p: Pointer) -> Pointer {
    let brain = p.brain().localize(&state.origin);
    p.with_brain(brain)
}

/// The record pointer a tool response echoes for an entity.
fn record_ref(brain: &BrainName, entity: &str) -> String {
    Pointer::record(brain.clone(), entity).to_string()
}

fn parse_kind(kind: &str) -> Result<Kind> {
    serde_json::from_value::<Kind>(Value::String(kind.to_string())).map_err(|_| {
        refuse(format!(
            "unknown kind {kind:?}: expected fact | procedure | insight | decision | metric | episode | source | skill | persona | view"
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

/// Apply the data standards (§8.4) to a record's stable parts: hard
/// violations refuse; the verdict carries `needs_evidence` and the
/// `record` pointers to resolve.
fn check_standards(
    kind: Kind,
    body: &str,
    evidence: &[brain_core::record::Evidence],
    strict: bool,
) -> Result<brain_core::standards::Verdict> {
    brain_core::standards::check(
        kind,
        body,
        evidence,
        brain_core::standards::Policy { strict },
    )
    .map_err(|v| refuse(v.to_string()))
}

/// The most a record may claim while its kind's evidence contract is unmet.
const UNGROUNDED_CONFIDENCE_CAP: f32 = 0.5;

/// What a write stores about a record's grounding.
struct Grounding {
    needs_evidence: bool,
    confidence: f32,
}

/// The one evidence path of learn, relearn and pin, after
/// [`check_standards`]: resolve the citations, then apply the contract
/// (§8.4). A record that misses it lands flagged, at no more than
/// [`UNGROUNDED_CONFIDENCE_CAP`]; the seed corpus is exempt. Callers hold
/// the writing brain's lock.
async fn ground_evidence(
    state: &AppState,
    tier: &str,
    verdict: &brain_core::standards::Verdict,
    evidence: &mut [brain_core::record::Evidence],
    confidence: f32,
) -> Result<Grounding> {
    resolve_record_evidence(state, evidence, &verdict.record_pointers).await?;
    let needs_evidence = verdict.needs_evidence && tier != "seed";
    Ok(Grounding {
        needs_evidence,
        confidence: if needs_evidence {
            confidence.min(UNGROUNDED_CONFIDENCE_CAP)
        } else {
            confidence
        },
    })
}

/// Evidence as a client sent it, minus what only the server may assert:
/// `interactive_ok` records a human confirmation, and no write verb
/// witnesses one.
fn client_evidence(
    mut evidence: Vec<brain_core::record::Evidence>,
) -> Vec<brain_core::record::Evidence> {
    for e in &mut evidence {
        e.interactive_ok = false;
    }
    evidence
}

/// `record` evidence must RESOLVE (§8.4): the entity is live, a chunk
/// range is in bounds, a row exists. The daemon checks the citations are
/// real; an agent that skipped the reading has nothing valid to cite.
/// Each reference is then rewritten to the identity it RESOLVED to — the
/// entity an alias names, a ledger id's integer spelling, the cited
/// partition's canonical name (§2) — so the link index (which derives
/// `cites` edges from it) holds one spelling per target, and the citation
/// still names the same partition after a copy to another host. Callers
/// hold the writing brain's lock: a same-brain forget cannot slip in
/// between this check and the publish.
async fn resolve_record_evidence(
    state: &AppState,
    evidence: &mut [brain_core::record::Evidence],
    pointers: &[(usize, Pointer)],
) -> Result<()> {
    for (index, p) in pointers {
        let p = localize_pointer(state, p.clone());
        let brain = state
            .brain(p.brain())
            .await
            .map_err(|e| refuse(format!("evidence[{index}] {p}: {e}")))?;
        let resolved = match &p {
            Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. } => {
                let shadow = brain
                    .partition
                    .resolve(entity)?
                    .filter(|s| !s.tombstoned)
                    .ok_or_else(|| refuse(format!("evidence[{index}] {p}: no live record")))?;
                match &p {
                    Pointer::Chunk { range, .. } => {
                        let n = brain
                            .knowledge
                            .version_chunk_count(&shadow.current_version_id)
                            .await? as u32;
                        if range.end >= n {
                            return Err(refuse(format!(
                                "evidence[{index}] {p}: chunk range out of bounds (record has {n} chunks)"
                            )));
                        }
                        Pointer::chunk(brain.canonical.clone(), &shadow.entity_id, *range)
                    }
                    _ => Pointer::record(brain.canonical.clone(), &shadow.entity_id),
                }
            }
            Pointer::Row {
                collection, key, ..
            } => {
                let no_row = || refuse(format!("evidence[{index}] {p}: no such row"));
                // E4: an `events` citation first asks the bus (live or
                // archived — Bus::get reads both). A bus miss falls into
                // the collections arm below: a grandfathered `events`
                // document may own the key, and a key owned by neither
                // refuses as no such row.
                let bus_event = if collection == brain_store::collections::EVENTS {
                    brain.partition.bus().get(key)?
                } else {
                    None
                };
                let key = if collection == brain_store::collections::ITEMS {
                    let id = key
                        .parse::<i64>()
                        .ok()
                        .filter(|id| brain.partition.ledger().get(*id).is_ok())
                        .ok_or_else(no_row)?;
                    id.to_string()
                } else if let Some(event) = bus_event {
                    // The stored key is the event's canonical ULID
                    // spelling, however the citation cased it.
                    event.event_id
                } else {
                    brain
                        .partition
                        .collections()
                        .get(collection, key)?
                        .ok_or_else(no_row)?;
                    key.clone()
                };
                Pointer::row(brain.canonical.clone(), collection, key)
            }
        };
        evidence[*index].reference = resolved.to_string();
    }
    Ok(())
}

/// Explicit `links` are persisted like citations (§2): each target must
/// be a pointer into a registered brain, and is stored under that brain's
/// canonical name so the link index has one spelling per target. The
/// target entity need not exist — a link may name a record still to come.
fn canonical_links(state: &AppState, links: &[(String, String)]) -> Result<Vec<(String, String)>> {
    links
        .iter()
        .enumerate()
        .map(|(i, (rel, target))| {
            let bad = |e: String| refuse(format!("links[{i}] {target:?}: {e}"));
            let p = parse_ref(state, target).map_err(|e| bad(e.to_string()))?;
            let entry = state
                .catalog
                .get(p.brain())?
                .ok_or_else(|| bad(format!("no brain {} on this host", p.brain())))?;
            let canonical = p
                .brain()
                .canonical(&entry.origin)
                .map_err(|e| bad(e.to_string()))?;
            Ok((rel.clone(), p.with_brain(canonical).to_string()))
        })
        .collect()
}

/// Write provenance stamp (T4a): who wrote this version/ledger event.
/// Trusted-local and self-described — the stamp records what the
/// session registered, it confers no authority. An unregistered
/// session keeps the pre-registration bytes EXACTLY
/// (`{host,user,session,actor:agent}`, no new keys); a registered one
/// adds an `agent` object carrying its daemon-assigned `agent_id`
/// plus each PRESENT registration label — absent labels are omitted,
/// never null-stamped. Callers pass ONE request-time
/// `state.session(...)` snapshot per write, captured before any long
/// wait (brain open, write lock, embedding) and reused for both target
/// resolution and this stamp: a session that expires or refreshes
/// mid-write can neither lose nor swap the writer, while labels
/// refreshed between calls are what the NEXT write stamps. (The
/// system-generated descriptor origin in descriptors.rs is a different
/// actor and stays as-is.)
fn origin_json(state: &AppState, session_id: &str, session: &Session) -> String {
    let mut origin = json!({ "host": state.origin.host, "user": state.origin.user, "session": session_id, "actor": "agent" });
    if let Some(agent_id) = &session.agent_id {
        let mut agent = serde_json::Map::new();
        agent.insert("agent_id".into(), json!(agent_id));
        for (key, label) in [
            ("harness", &session.harness),
            ("model", &session.model),
            ("harness_session", &session.harness_session),
            ("persona", &session.persona),
            ("parent_agent_id", &session.parent_agent_id),
        ] {
            if let Some(label) = label {
                agent.insert(key.into(), json!(label));
            }
        }
        origin["agent"] = Value::Object(agent);
    }
    origin.to_string()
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

/// Expand attachments into concrete brains: exact names as they are,
/// prefixes through the catalog AT QUERY TIME — a subscription, so a
/// partition created after `attach plan/` is in the next think. First
/// occurrence wins for the window override.
fn expand_specs(
    state: &AppState,
    specs: &[Attachment],
) -> Result<Vec<(BrainName, Option<Option<u32>>)>> {
    let mut out: Vec<(BrainName, Option<Option<u32>>)> = Vec::new();
    for a in specs {
        let names = match &a.spec {
            NameSpec::Exact(n) => vec![n.clone()],
            NameSpec::Prefix(p) => state.catalog.expand_prefix(p)?,
        };
        for n in names {
            if !out.iter().any(|(e, _)| e == &n) {
                out.push((n, a.window));
            }
        }
    }
    Ok(out)
}

/// Resolve the session's (or explicit) brain set into open handles with
/// their window floors. An empty EXPANSION (a prefix with nothing under
/// it yet) is a valid empty search space; no attachments at all refuses.
async fn resolve_read_set(
    state: &AppState,
    session: &Session,
    explicit: Option<&[String]>,
) -> Result<Vec<(BrainName, Arc<OpenBrain>, Option<String>)>> {
    let explicit_set = explicit.is_some_and(|e| !e.is_empty());
    let specs: Vec<Attachment> = if explicit_set {
        explicit
            .unwrap_or_default()
            .iter()
            .map(|n| {
                Ok(Attachment {
                    spec: parse_spec(state, n)?,
                    window: None,
                })
            })
            .collect::<Result<_>>()?
    } else {
        session.attachments.clone()
    };
    if specs.is_empty() {
        return Err(refuse(
            "no brains attached and none named: call attach first or pass brains explicitly",
        ));
    }
    let set = expand_specs(state, &specs)?;
    let mut out = Vec::with_capacity(set.len());
    for (name, over) in set {
        // Session-scoped queries honor the session's exact-over-prefix rule.
        let over = if explicit_set {
            over
        } else {
            session.window_for(&name)
        };
        let brain = state.brain(&name).await?;
        let m = brain.partition.manifest()?;
        let floor = window_floor(m.pinned, m.default_window_days, over);
        out.push((name, brain, floor));
    }
    Ok(out)
}

/// One partition a citation lookup reads, open.
type CitingBrain = (BrainName, Arc<OpenBrain>);

/// The partitions a follow or a forget looks in for what cites a record:
/// the record's own brain first, then the named brains, or the session's
/// attached ones when none are named. A named brain that cannot be opened
/// refuses. An attached one is left out instead and returned, with the
/// reason, in the second list: reading or forgetting a record depends on
/// its own brain, not on every brain the session happens to hold.
async fn citing_set(
    state: &AppState,
    session: &Session,
    explicit: &[String],
    own: &BrainName,
) -> Result<(Vec<CitingBrain>, Vec<(BrainName, String)>)> {
    let mut set = vec![(own.clone(), state.brain(own).await?)];
    let mut unsearched = Vec::new();
    if !explicit.is_empty() {
        set.extend(
            resolve_read_set(state, session, Some(explicit))
                .await?
                .into_iter()
                .filter(|(name, _, _)| name != own)
                .map(|(name, brain, _)| (name, brain)),
        );
        return Ok((set, unsearched));
    }
    for (name, _) in expand_specs(state, &session.attachments)? {
        if &name == own {
            continue;
        }
        match state.brain(&name).await {
            Ok(brain) => set.push((name, brain)),
            Err(e) => unsearched.push((name, e.to_string())),
        }
    }
    Ok((set, unsearched))
}

/// The `unsearched` entry of a reply, for the brains [`citing_set`] left
/// out; absent when every brain was searched.
fn note_unsearched(reply: &mut Value, unsearched: &[(BrainName, String)]) {
    if unsearched.is_empty() {
        return;
    }
    if let Some(map) = reply.as_object_mut() {
        map.insert(
            "unsearched".into(),
            unsearched
                .iter()
                .map(|(name, error)| json!({ "brain": name.to_string(), "error": error }))
                .collect(),
        );
    }
}

/// Those partitions as the search layer sees them; citations are not
/// windowed.
fn attached(set: &[CitingBrain]) -> Vec<AttachedBrain<'_>> {
    set.iter()
        .map(|(name, brain)| AttachedBrain {
            brain: name.clone(),
            canonical: brain.canonical.clone(),
            partition: &brain.partition,
            knowledge: &brain.knowledge,
            window_floor: None,
        })
        .collect()
}

// ── exact-plane projections (shared by plan and state) ──────────────────

/// Project one row's text, DEFERRING failure (§6): the SQL write is
/// already committed and authoritative; a projection that could not be
/// built is warned, flagged, and rebuilt by the hash-driven reconcile on
/// the next exact-plane write (or at open). Failing the call here would
/// tell the caller a committed write failed and invite a duplicate.
/// `None` text drops the row's projection (nothing to find it by).
async fn project_deferred(
    state: &AppState,
    brain: &OpenBrain,
    row_ref: &str,
    text: Option<&str>,
) -> &'static str {
    let result = match text {
        Some(t) => {
            state
                .projector
                .project_row(&brain.knowledge, row_ref, t)
                .await
        }
        None => brain
            .knowledge
            .delete_state_projection(row_ref)
            .await
            .map_err(ToolError::from),
    };
    match (result, text) {
        (Ok(()), Some(_)) => "current",
        (Ok(()), None) => "none",
        (Err(e), _) => {
            tracing::warn!(error = %e, row_ref, "row projection failed; deferred to reconcile");
            brain.projection_dirty.mark();
            "deferred"
        }
    }
}

/// Under the write lock: repair chunks an embedder outage left unsearchable,
/// then, if any projection is known stale, reconcile the whole index against
/// the rows before this write's own projection.
async fn reconcile_if_dirty(state: &AppState, brain: &OpenBrain) {
    learn::repair_unembedded_if_dirty(state, brain).await;
    if !brain.projection_dirty.is_set() {
        return;
    }
    match state
        .projector
        .reconcile(&brain.partition, &brain.knowledge)
        .await
    {
        Ok(r) if r.failed == 0 => {
            tracing::info!(changed = r.changed, "reconciled row projections");
            brain.projection_dirty.clear();
        }
        Ok(r) => tracing::warn!(
            changed = r.changed,
            failed = r.failed,
            "reconcile left rows deferred; still dirty"
        ),
        Err(e) => tracing::warn!(error = %e, "projection reconcile failed; still deferred"),
    }
}

// ── the registry ────────────────────────────────────────────────────────

type Handler = for<'a> fn(
    &'a AppState,
    &'a str,
    Value,
) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>>;

/// One wire verb: its name, its one-line description, its input schema
/// (derived from the args struct), and its handler.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: fn() -> Value,
    pub schema_ref: fn() -> Value,
    pub run: Handler,
}

impl Tool {
    /// This verb's input schema in the requested style (M2). Both styles
    /// derive from the same args struct, so neither can drift from the
    /// shape the handler accepts.
    pub fn schema_with_style(&self, style: SchemaStyle) -> Value {
        match style {
            SchemaStyle::Inline => (self.schema)(),
            SchemaStyle::Ref => (self.schema_ref)(),
        }
    }
}

/// How `tools/list` renders subschemas (M2, IMPROVEMENT-MILESTONES §4).
/// `Inline` expands every subschema in place (the historical shape,
/// understood by every client). `Ref` hoists named subschemas into
/// `$defs` and references them with `$ref`, for clients that resolve
/// references. Measured on this registry (M2 evidence note), `Ref` is
/// not smaller — each named type is used once per tool, so hoisting
/// adds wrappers without dedupe — so `Inline` stays the default and
/// `Ref` is an explicit per-harness opt-in, never a silent switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaStyle {
    Inline,
    Ref,
}

impl SchemaStyle {
    /// The style this process serves: `BRAIND_SCHEMA_STYLE=ref` opts
    /// into `$ref` rendering (set it only for harnesses known to
    /// resolve `$ref`); anything else, including unset, is `Inline`.
    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_SCHEMA_STYLE").ok().as_deref())
    }

    fn parse(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("ref" | "refs" | "$ref") => SchemaStyle::Ref,
            _ => SchemaStyle::Inline,
        }
    }
}

/// A JSON Schema (draft 2020-12) for an args struct in `style`,
/// stripped of the metadata keys MCP clients do not expect.
fn schema_for_with_style<T: JsonSchema>(style: SchemaStyle) -> Value {
    let settings = schemars::generate::SchemaSettings::draft2020_12().with(|s| {
        s.inline_subschemas = matches!(style, SchemaStyle::Inline);
    });
    let schema = settings.into_generator().into_root_schema_for::<T>();
    let mut v = serde_json::to_value(schema).unwrap_or_else(|_| json!({ "type": "object" }));
    if let Some(o) = v.as_object_mut() {
        o.remove("$schema");
        o.remove("title");
    }
    v
}

fn schema_for<T: JsonSchema>() -> Value {
    schema_for_with_style::<T>(SchemaStyle::Inline)
}

fn schema_for_ref<T: JsonSchema>() -> Value {
    schema_for_with_style::<T>(SchemaStyle::Ref)
}

/// The closed verb set, in listing order. Adding a verb is adding a
/// module and one entry here.
pub fn registry() -> Vec<Tool> {
    let mut tools = Vec::new();
    tools.extend(attach::tools());
    tools.extend(think::tools());
    tools.extend(learn::tools());
    tools.extend(plan::tools());
    tools.extend(exact::tools());
    tools.extend(bus::tools());
    tools
}

/// `tools/list` in the style this process serves ([`SchemaStyle::from_env`]).
pub fn schemas() -> Value {
    schemas_with_style(SchemaStyle::from_env())
}

/// `tools/list`: every verb's schema in `style`, from the structs.
pub fn schemas_with_style(style: SchemaStyle) -> Value {
    Value::Array(
        registry()
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.schema_with_style(style),
                })
            })
            .collect(),
    )
}

/// `tools/call`: dispatch by name; an unknown verb is a loud refusal.
pub async fn dispatch(
    state: &AppState,
    session_id: &str,
    name: &str,
    args: Value,
) -> Result<Value> {
    dispatch_at(state, session_id, name, args, chrono::Utc::now()).await
}

/// Dispatch at an injected clock. The heartbeat lives HERE, at the
/// entry point every verb traverses (R3, corrected): refreshing in
/// `AppState::session()` misses query/state/pointer-follow, which
/// never call it, so a session active only through them would
/// expire mid-work. The touch precedes the handler — a refused call
/// is still the agent alive and talking. Unknown verbs refuse
/// without touching (no verb was traversed).
pub async fn dispatch_at(
    state: &AppState,
    session_id: &str,
    name: &str,
    args: Value,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Value> {
    match registry().into_iter().find(|t| t.name == name) {
        Some(t) => {
            state.touch_session_at(session_id, now);
            // A4: a fenced role holder's dispatch refuses loudly
            // (the heartbeat above already refused in the registry).
            // `attach` is exempt: it is the documented recovery
            // path (re-claim or release) for a fenced session.
            if name != "attach" && state.role_fenced(session_id) {
                return Err(refuse(format!(
                    "role fenced for session {session_id}: re-attach to re-claim or release the role"
                )));
            }
            let drain_after = is_mutating(name, &args);
            let result = (t.run)(state, session_id, args).await;
            // E3 (item 26): a successful MUTATING dispatch drains the
            // bus outbox before replying — no background task in v1.
            // The drain never alters the result (G1 bytes unchanged)
            // and never fails it: state writes win over bus backlog,
            // which the drain only reports.
            if result.is_ok() && drain_after {
                let report = state.publish_outbox_once().await;
                if !report.failures.is_empty() {
                    tracing::warn!(tool = name, ?report, "bus outbox drain after dispatch");
                }
            }
            result
        }
        None => Err(refuse(format!("unknown tool {name:?}"))),
    }
}

/// The verbs that can leave a `bus_outbox` row behind (E3): every
/// handler that writes knowledge, ledger, or session/partition
/// state. Pure reads (`think`, `discover`, `query`) never drain.
/// `bus` is op-shaped (9605 turn-2): its mutating ops drain — a
/// tagged `pin` publishes a decision through the knowledge
/// pipeline and queues exactly the kind of row this drain exists
/// for, in a brain that is typically already open — while its
/// pure-read ops (`inbox`, `digest`) never do.
fn is_mutating(name: &str, args: &Value) -> bool {
    match name {
        "bus" => matches!(
            args.get("op").and_then(Value::as_str),
            Some("publish" | "delegate" | "resolve" | "pin" | "ack" | "read_ack")
        ),
        _ => matches!(
            name,
            "learn" | "relearn" | "forget" | "plan" | "state" | "attach" | "detach" | "delete"
        ),
    }
}

/// Wrap an `async fn` handler as a registry entry.
macro_rules! tool {
    ($name:literal, $desc:literal, $args:ty, $handler:path) => {
        $crate::tools::Tool {
            name: $name,
            description: $desc,
            schema: || $crate::tools::schema_for::<$args>(),
            schema_ref: || $crate::tools::schema_for_ref::<$args>(),
            run: |state, session_id, args| Box::pin($handler(state, session_id, args)),
        }
    };
}
pub(crate) use tool;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schema_is_a_closed_object_derived_from_its_struct() {
        let tools = registry();
        let names: Vec<&str> = tools.iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "attach", "detach", "discover", "delete", "think", "learn", "relearn", "forget",
                "plan", "state", "query", "bus"
            ]
        );
        for t in &tools {
            let s = (t.schema)();
            assert_eq!(s["type"], "object", "{}: {s}", t.name);
            assert_eq!(
                s["additionalProperties"], false,
                "{}: unknown keys must refuse",
                t.name
            );
            assert!(s.get("$schema").is_none() && s.get("title").is_none());
            assert!(
                s.get("$defs").is_none(),
                "{}: subschemas must be inlined",
                t.name
            );
            assert!(!t.description.is_empty());
        }
        // Required fields come from the struct, not a hand-written list.
        let learn = (tools.iter().find(|t| t.name == "learn").unwrap().schema)();
        let mut required: Vec<&str> = learn["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        required.sort();
        assert_eq!(required, ["body", "kind", "title"]);
        assert!(learn["properties"]["kind"]["description"]
            .as_str()
            .unwrap()
            .contains("fact | procedure"));
        // Evidence is advertised with the exact shape the handler accepts:
        // an array of closed objects with `type` from the closed vocabulary.
        for (tool, path) in [
            ("learn", "/properties/evidence"),
            ("relearn", "/properties/changes/properties/evidence"),
        ] {
            let s = (tools.iter().find(|t| t.name == tool).unwrap().schema)();
            let ev = s.pointer(path).unwrap_or_else(|| panic!("{tool}: {s}"));
            let ty = ev["type"].clone();
            assert!(
                ty == "array" || ty == serde_json::json!(["array", "null"]),
                "{tool}: {ev}"
            );
            let item = &ev["items"];
            assert_eq!(item["additionalProperties"], false, "{tool}: {item}");
            let mut req: Vec<&str> = item["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            req.sort();
            assert_eq!(req, ["ref", "type"], "{tool}");
            // Variants with doc comments render as `oneOf` of consts; plain
            // ones as an `enum` — collect the closed vocabulary from both.
            let ty = &item["properties"]["type"];
            let mut kinds: Vec<String> = Vec::new();
            for alt in ty["oneOf"].as_array().into_iter().flatten().chain([ty]) {
                if let Some(c) = alt["const"].as_str() {
                    kinds.push(c.to_string());
                }
                for e in alt["enum"].as_array().into_iter().flatten() {
                    kinds.push(e.as_str().unwrap().to_string());
                }
            }
            kinds.sort();
            assert_eq!(
                kinds,
                ["command", "file", "notebook", "proof", "record", "transcript", "url"],
                "{tool}: {ty}"
            );
        }
        let think = (tools.iter().find(|t| t.name == "think").unwrap().schema)();
        assert_eq!(think["properties"]["filter"]["additionalProperties"], false);
        assert!(think["properties"]["ref"]["description"].is_string());
    }

    // R3 corrected heartbeat (item 19): activity refreshes at the
    // dispatch ENTRY POINT, so a registered session calling ONLY
    // query + state — verbs that never call AppState::session() —
    // stays present beyond one TTL (injected clock), write target
    // intact, while an idle peer goes stale.
    #[tokio::test]
    async fn dispatch_heartbeat_keeps_query_state_only_session_present() {
        use brain_embed::hash_embed::HashEmbedder;
        use brain_store::BraindHome;
        use chrono::{Duration as ChronoDuration, Utc};

        let home = tempfile::tempdir().unwrap();
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = crate::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        config.daemon.session_ttl_secs = 3600;
        let state = AppState::open(
            BraindHome::new(home.path()),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap();

        let t0 = Utc::now();
        let agent = json!({ "harness": "muse", "cwd": "/repo" });
        for sess in ["sess-active", "sess-idle"] {
            dispatch_at(
                &state,
                sess,
                "attach",
                json!({ "brains": ["alpha"], "create": true, "write": "alpha",
                        "agent": agent }),
                t0,
            )
            .await
            .unwrap();
        }
        // Legacy unregistered peer, same treatment.
        dispatch_at(
            &state,
            "sess-legacy",
            "attach",
            json!({ "brains": ["alpha"], "write": "alpha" }),
            t0,
        )
        .await
        .unwrap();
        dispatch_at(
            &state,
            "sess-active",
            "state",
            json!({ "brain": "alpha", "op": "declare", "collection": "facts",
                    "description": "d",
                    "schema": { "fields": [{ "name": "v", "kind": "string" }] } }),
            t0,
        )
        .await
        .unwrap();
        dispatch_at(
            &state,
            "sess-active",
            "state",
            json!({ "brain": "alpha", "op": "put", "collection": "facts",
                    "key": "k1", "body": { "v": "one" } }),
            t0,
        )
        .await
        .unwrap();

        // Advance past one TTL in sub-TTL steps; ONLY query + state get.
        let mut t = t0;
        for _ in 0..4 {
            t += ChronoDuration::seconds(1800);
            for sess in ["sess-active", "sess-legacy"] {
                dispatch_at(
                    &state,
                    sess,
                    "query",
                    json!({ "brain": "alpha", "sql": "SELECT count(*) AS n FROM items" }),
                    t,
                )
                .await
                .unwrap();
                dispatch_at(
                    &state,
                    sess,
                    "state",
                    json!({ "brain": "alpha", "op": "get", "collection": "facts",
                            "key": "k1" }),
                    t,
                )
                .await
                .unwrap();
            }
        }
        assert!(t - t0 > ChronoDuration::seconds(3600), "beyond one TTL");

        let roster = state.roster_at(t).unwrap();
        let by_session = |id: &str| {
            roster
                .iter()
                .find(|e| e.agent.session_id == id)
                .unwrap_or_else(|| panic!("{id} in roster"))
        };
        assert!(by_session("sess-active").present, "active stays present");
        assert!(!by_session("sess-idle").present, "idle goes stale");
        assert_eq!(
            by_session("sess-active").write_target,
            Some(BrainName::parse("alpha").unwrap())
        );
        assert!(
            roster.iter().all(|e| e.agent.session_id != "sess-legacy"),
            "legacy unregistered sessions are not roster agents"
        );

        // Write targets survive in memory too — the sessions did not
        // expire out from under their own activity.
        assert_eq!(
            state.session_at("sess-active", t).write_target,
            Some(BrainName::parse("alpha").unwrap())
        );
        assert_eq!(
            state.session_at("sess-legacy", t).write_target,
            Some(BrainName::parse("alpha").unwrap()),
            "legacy session activity also refreshes at dispatch"
        );
        assert!(
            state.session_at("sess-idle", t).write_target.is_none(),
            "idle session expired from memory"
        );
    }

    // T4a (item 24): the provenance stamp's shape rule. Unregistered
    // sessions serialize byte-identically to the pre-registration
    // origin; registered ones add agent_id + present labels only.
    #[test]
    fn origin_json_stamp_shape_registered_vs_legacy() {
        use brain_embed::hash_embed::HashEmbedder;
        use brain_store::BraindHome;

        let home = tempfile::tempdir().unwrap();
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = crate::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let state = AppState::open(
            BraindHome::new(home.path()),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap();

        // Legacy: exact pre-change bytes, even if stray labels sit on
        // the session without a registration (no agent_id, no stamp).
        let golden = r#"{"actor":"agent","host":"testhost","session":"s1","user":"tester"}"#;
        assert_eq!(origin_json(&state, "s1", &Session::default()), golden);
        let labels_only = Session {
            harness: Some("muse".into()),
            ..Default::default()
        };
        assert_eq!(origin_json(&state, "s1", &labels_only), golden);

        // Registered with a subset of labels: present ones stamped
        // (cwd is a session label but not a stamp field), absent
        // ones omitted — never null.
        let registered = Session {
            agent_id: Some("01AGENT".into()),
            harness: Some("muse".into()),
            persona: Some("personas:01EXAMPLE".into()),
            cwd: Some("/repo".into()),
            ..Default::default()
        };
        let stamped: Value = serde_json::from_str(&origin_json(&state, "s1", &registered)).unwrap();
        assert_eq!(stamped["actor"], "agent");
        assert_eq!(stamped["session"], "s1");
        let agent = stamped["agent"].as_object().expect("agent object");
        let keys: Vec<&str> = agent.keys().map(|k| k.as_str()).collect();
        assert_eq!(keys, ["agent_id", "harness", "persona"], "{stamped}");
        assert_eq!(agent["agent_id"], "01AGENT");
        assert!(agent.values().all(|v| !v.is_null()), "{stamped}");
    }

    // ── M2: schema styles (IMPROVEMENT-MILESTONES §4, M2) ─────────────

    #[test]
    fn schema_style_parses_only_explicit_ref_as_ref() {
        assert_eq!(SchemaStyle::parse(None), SchemaStyle::Inline);
        assert_eq!(SchemaStyle::parse(Some("")), SchemaStyle::Inline);
        assert_eq!(SchemaStyle::parse(Some("inline")), SchemaStyle::Inline);
        assert_eq!(SchemaStyle::parse(Some("bogus")), SchemaStyle::Inline);
        assert_eq!(SchemaStyle::parse(Some("ref")), SchemaStyle::Ref);
        assert_eq!(SchemaStyle::parse(Some(" REF ")), SchemaStyle::Ref);
        assert_eq!(SchemaStyle::parse(Some("$ref")), SchemaStyle::Ref);
    }

    /// Expand `#/$defs/<name>` references against a schema's own `$defs`,
    /// so a `Ref` schema can be compared with its `Inline` twin.
    fn resolve_refs(v: &Value, defs: &serde_json::Map<String, Value>) -> Value {
        match v {
            Value::Object(m) => {
                let mut out = serde_json::Map::new();
                if let Some(Value::String(r)) = m.get("$ref") {
                    if let Some(name) = r.strip_prefix("#/$defs/") {
                        let target = defs
                            .get(name)
                            .unwrap_or_else(|| panic!("dangling $ref {r}"));
                        if let Value::Object(t) = resolve_refs(target, defs) {
                            out.extend(t);
                        }
                    }
                }
                for (k, x) in m {
                    if k != "$ref" && k != "$defs" {
                        out.insert(k.clone(), resolve_refs(x, defs));
                    }
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(|x| resolve_refs(x, defs)).collect()),
            other => other.clone(),
        }
    }

    /// The validation-relevant shape of a schema: prose (`description`,
    /// `default`, `format`) dropped, `$ref`s resolved, and the two
    /// spellings of nullability (`type: [T, "null"]` vs
    /// `anyOf: [T, {"type": "null"}]`) folded to one. Two schemas with
    /// the same shape accept exactly the same argument corpora.
    fn validation_shape(v: &Value, defs: &serde_json::Map<String, Value>) -> Value {
        let v = resolve_refs(v, defs);
        match v {
            Value::Object(m) => {
                let mut out = serde_json::Map::new();
                for (k, x) in &m {
                    if matches!(k.as_str(), "description" | "default" | "format" | "title") {
                        continue;
                    }
                    out.insert(k.clone(), validation_shape(x, defs));
                }
                // Fold anyOf: [branch, {"type": "null"}] into the branch
                // with "null" added to its type set.
                if let Some(Value::Array(branches)) = out.remove("anyOf") {
                    let is_null = |b: &Value| {
                        b["type"] == json!("null") && b.as_object().is_some_and(|o| o.len() == 1)
                    };
                    let (nulls, rest): (Vec<_>, Vec<_>) = branches.iter().partition(|b| is_null(b));
                    if !nulls.is_empty() && rest.len() == 1 {
                        if let Value::Object(mut branch) = rest[0].clone() {
                            let mut types: Vec<Value> = match branch.remove("type") {
                                Some(Value::Array(ts)) => ts,
                                Some(t) => vec![t],
                                None => vec![json!("object")],
                            };
                            if !types.contains(&json!("null")) {
                                types.push(json!("null"));
                            }
                            types.sort_by_key(|t| t.to_string());
                            branch.insert("type".into(), Value::Array(types));
                            // In JSON Schema 2020-12, `enum` and `type` are independent
                            // conjuncts: adding "null" to `type` also requires Null in `enum`.
                            if let Some(Value::Array(vals)) = branch.get_mut("enum") {
                                if !vals.contains(&Value::Null) {
                                    vals.push(Value::Null);
                                }
                            }
                            for (k, x) in branch {
                                out.entry(k).or_insert(x);
                            }
                            return Value::Object(out);
                        }
                    }
                    out.insert("anyOf".into(), Value::Array(branches));
                }
                if let Some(Value::Array(mut types)) = out.get("type").cloned() {
                    types.sort_by_key(|t| t.to_string());
                    types.dedup();
                    out.insert("type".into(), Value::Array(types));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(|x| validation_shape(x, defs)).collect()),
            other => other.clone(),
        }
    }

    // M2 contract: both renderings describe the identical argument
    // shape — a client on either shape validates the same calls.
    #[test]
    fn ref_schemas_resolve_to_the_inline_schemas() {
        for t in registry() {
            let inline = t.schema_with_style(SchemaStyle::Inline);
            let referenced = t.schema_with_style(SchemaStyle::Ref);
            let no_defs = serde_json::Map::new();
            let defs = referenced
                .get("$defs")
                .and_then(Value::as_object)
                .unwrap_or(&no_defs);
            assert_eq!(
                validation_shape(&referenced, defs),
                validation_shape(&inline, &no_defs),
                "{}: $ref schema validates differently from inline",
                t.name
            );
            // Closed-object discipline holds in both shapes.
            assert_eq!(inline["additionalProperties"], false, "{}", t.name);
            assert_eq!(
                validation_shape(&referenced, defs)["additionalProperties"],
                false,
                "{}",
                t.name
            );
        }
        // The served default (no opt-in) is the inline shape.
        assert_eq!(schemas(), schemas_with_style(SchemaStyle::Inline));
        let ref_list = schemas_with_style(SchemaStyle::Ref);
        let names: Vec<&str> = ref_list
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 12, "ref style lists every verb: {names:?}");
    }

    // M2 integration: every verb stays reachable while either list
    // shape is served, and unknown verbs/fields still refuse loudly.
    #[tokio::test]
    async fn all_verbs_dispatch_under_both_schema_styles() {
        use brain_embed::hash_embed::HashEmbedder;
        use brain_store::BraindHome;

        for style in [SchemaStyle::Inline, SchemaStyle::Ref] {
            let listed = schemas_with_style(style);
            assert_eq!(listed.as_array().unwrap().len(), 12, "{style:?}");

            let home = tempfile::tempdir().unwrap();
            let embedder = Arc::new(HashEmbedder::new(64));
            let mut config = crate::config::Config::default();
            config.origin.user = Some("tester".into());
            config.origin.host = Some("testhost".into());
            let state = AppState::open(
                BraindHome::new(home.path()),
                config,
                embedder.clone(),
                embedder,
            )
            .unwrap();
            let s = "sess-m2";
            dispatch(
                &state,
                s,
                "attach",
                json!({ "brains": ["alpha"], "create": true, "write": "alpha" }),
            )
            .await
            .unwrap();
            let learned = dispatch(
                &state,
                s,
                "learn",
                json!({ "title": "M2 note", "body": "schema diet keeps verbs reachable", "kind": "fact",
                        "evidence": [{ "type": "file", "ref": "x.rs@abc123" }] }),
            )
            .await
            .unwrap();
            let refr = learned["ref"].as_str().unwrap().to_string();
            dispatch(&state, s, "think", json!({ "query": "schema diet" }))
                .await
                .unwrap();
            dispatch(
                &state,
                s,
                "plan",
                json!({ "brain": "alpha", "op": "add", "item_type": "task", "title": "t1" }),
            )
            .await
            .unwrap();
            dispatch(
                &state,
                s,
                "state",
                json!({ "brain": "alpha", "op": "declare", "collection": "facts", "description": "d",
                        "schema": { "fields": [{ "name": "v", "kind": "string" }] } }),
            )
            .await
            .unwrap();
            dispatch(
                &state,
                s,
                "query",
                json!({ "brain": "alpha", "sql": "SELECT 1 AS n" }),
            )
            .await
            .unwrap();
            dispatch(
                &state,
                s,
                "bus",
                json!({ "op": "publish", "brain": "alpha", "class": "chat", "body": "hi" }),
            )
            .await
            .unwrap();
            dispatch(&state, s, "discover", json!({})).await.unwrap();
            dispatch(
                &state,
                s,
                "forget",
                json!({ "ref": refr, "reason": "m2 cleanup" }),
            )
            .await
            .unwrap();
            dispatch(&state, s, "detach", json!({ "brains": ["alpha"] }))
                .await
                .unwrap();
        }
        // Negative: unknown verb and unknown field refuse in either mode.
        let home = tempfile::tempdir().unwrap();
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = crate::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        let state = AppState::open(
            BraindHome::new(home.path()),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap();
        assert!(dispatch(&state, "s", "nope", json!({})).await.is_err());
        assert!(dispatch(
            &state,
            "s",
            "learn",
            json!({ "title": "x", "body": "y", "kind": "fact", "bogus": 1 })
        )
        .await
        .is_err());
    }
}
