//! MCP protocol layer (§7): JSON-RPC 2.0 over streamable HTTP POST /mcp.
//! Everything protocol-shaped is confined to this module (§7.2); tools live
//! in tools.rs and know nothing about JSON-RPC.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::state::{AppState, AuthLevel, JobScope};
use crate::tools::call_tool;

const PROTOCOL_VERSION: &str = "2025-06-18";

/// Wire item schema for `evidence` arrays (§3.2 `Evidence`, serde-renamed
/// fields `type`/`ref`). Declared on every tool that takes evidence so
/// clients learn the shape from the tool surface — malformed items are
/// rejected loudly by tools.rs, so the schema here is the first defense.
fn evidence_schema() -> Value {
    json!({"type": "array", "items": {"type": "object", "properties": {
        "type": {"type": "string", "enum": ["file", "command", "url", "notebook", "transcript"]},
        "ref": {"type": "string", "description": "path@sha for files, the command line for commands, the URL for urls, notebooklm://<notebook>/<source> for notebooks"},
        "note": {"type": "string"},
        "expect": {"type": "string", "description": "expected outcome, for command evidence"}
    }, "required": ["type", "ref"]}})
}

/// Wire item schema for `links` arrays (§3.3 `Link`, closed rel vocabulary).
fn links_schema() -> Value {
    json!({"type": "array", "items": {"type": "object", "properties": {
        "rel": {"type": "string", "enum": ["requires", "produces", "part_of", "see_also", "contradicts"]},
        "to": {"type": "string", "description": "brain:ulid record ref"},
        "note": {"type": "string"}
    }, "required": ["rel", "to"]}})
}

/// The closed §3.3 kind vocabulary (tools.rs `parse_kind` enforces it).
fn kind_schema() -> Value {
    json!({"type": "string", "enum": [
        "fact", "procedure", "insight", "decision", "metric", "episode", "source", "skill", "persona"
    ]})
}

/// The §9 tool catalog: name, description, input schema.
fn tool_catalog() -> Value {
    let t = |name: &str, desc: &str, props: Value, required: Value| {
        json!({
            "name": name,
            "description": desc,
            "inputSchema": {"type": "object", "properties": props, "required": required}
        })
    };
    json!([
        t("attach_brains", "Attach brains to a new braind session; returns session_id (set X-Braind-Session). Static-header clients that can't set it work sessionless: think takes explicit brains, learn takes brain=, and brain:ulid refs carry their own scope. Empty brains = §8.2 discovery: cwd repo-walk to .braind/brain.toml (auto-created per policy), then configured defaults.",
          json!({"brains": {"type": "array", "items": {"type": "string"}}, "write_target": {"type": "string"}, "cwd": {"type": "string"}}), json!([])),
        t("detach_brains", "Remove brains from the session attach set.",
          json!({"brains": {"type": "array", "items": {"type": "string"}}}), json!(["brains"])),
        t("learn", "Write a knowledge record to the session write target (or brain=). Kinds are contracts: missing evidence lands needs_evidence at reduced confidence. Route before writing: knowledge that would hold on another project goes to its technology's domain brain; the project-specific application goes to the project/plan brain with a requires link to the domain record. Write discoveries when discovered, not at wrap-up.",
          json!({"title": {"type": "string"}, "body": {"type": "string"}, "kind": kind_schema(), "topics": {"type": "array", "items": {"type": "string"}}, "tags": {"type": "array", "items": {"type": "string"}}, "evidence": evidence_schema(), "links": links_schema(), "brain": {"type": "string"}, "confidence": {"type": "number"}, "tier": {"type": "string"}}),
          json!(["title", "body"])),
        t("think", "Two-stage retrieval across attached brains (or explicit brains= — no session needed). Returns budget-capped envelopes with leads, coverage, cursor paging. focus= names a searched brain to get advisory drift telemetry: signal leading|trailing|absent plus score margin — rank-based, never a gate — and a locus report tracking the focused query stream: step_drift (this query vs the stream's EMA centroid), seam=true when that drift breaks the stream's own rolling μ+σ boundary (a semantic phase transition — for an orchestrator, the cue to re-evaluate the frontier/base, not an error), and anchor_drift (the stream vs the brain's manifest centroid — refresh the manifest after curation to re-pin the anchor). All advisory; raw values are uncalibrated, compare only within one stream. Search before acting: prior agents' findings are one query away. In orchestrated runs a focus report of absent, on a need your assignment should cover, means stop and escalate to your orchestrator — not research it yourself.",
          json!({"query": {"type": "string"}, "n": {"type": "integer"}, "filter": {"type": "object"}, "within": {"type": "object"}, "budget_tokens": {"type": "integer"}, "cursor": {"type": "integer"}, "include_stale": {"type": "boolean"}, "brains": {"type": "array", "items": {"type": "string"}}, "focus": {"type": "string"}}),
          json!(["query"])),
        t("expand", "Progressive disclosure into one record: view=outline|dependencies|record, section=..., or chunk neighbors. view=record returns the exact stored record JSON (body, evidence, links, confidence) — use it before preparing a relearn body patch. brain:ulid ids work sessionless. Refs you were handed are live state — expand them rather than trusting pasted snapshots.",
          json!({"id": {"type": "string"}, "view": {"type": "string", "enum": ["outline", "dependencies", "record"]}, "section": {"type": "string"}, "chunk": {"type": "integer"}, "n": {"type": "integer"}, "budget_tokens": {"type": "integer"}}),
          json!(["id"])),
        t("relearn", "Patch a record in place ({patch}) or supersede it ({supersede_with}). Unknown keys are rejected, and the response echoes applied_keys — verify it. body replaces the whole body (fetch the original via expand view=record first); append_body appends instead; section replaces one named markdown section in place, leaving the rest intact — the safe edit for long records. body/append_body/section are mutually exclusive. brain:ulid ids work sessionless. Correct a record in the brain that served it — the ref carries provenance. A verdict on an existing record IS a relearn of that record (confirm, adjust, or supersede), never a new record written beside it.",
          json!({"id": {"type": "string"},
                 "patch": {"type": "object", "properties": {
                     "title": {"type": "string"},
                     "body": {"type": "string", "description": "whole-body replace"},
                     "append_body": {"type": "string", "description": "append to the existing body; mutually exclusive with body/section"},
                     "section": {"type": "object", "properties": {
                         "heading": {"type": "string", "description": "the markdown heading naming the section to replace (matched case-insensitively; refuses if missing or ambiguous)"},
                         "body": {"type": "string", "description": "replacement content placed under that heading; the heading line is preserved"}
                     }, "required": ["heading", "body"], "additionalProperties": false,
                     "description": "replace one section's content in place; mutually exclusive with body/append_body"},
                     "confidence": {"type": "number"},
                     "tags": {"type": "array", "items": {"type": "string"}},
                     "topics": {"type": "array", "items": {"type": "string"}},
                     "evidence": evidence_schema(), "links": links_schema()},
                     "additionalProperties": false},
                 "supersede_with": {"type": "object", "properties": {
                     "kind": kind_schema(),
                     "title": {"type": "string"}, "body": {"type": "string"},
                     "confidence": {"type": "number"},
                     "evidence": evidence_schema(), "links": links_schema()},
                     "additionalProperties": false,
                     "description": "replacement record; topics and tier are inherited from the superseded record"},
                 "reason": {"type": "string"}}),
          json!(["id"])),
        t("forget", "Tombstone (default) or hard-delete a record; the journal keeps the audit trail. Tombstone what is abjectly false (never was true) in its home brain even when that brain is outside your current task — but check inbound links first; what depended on it needs correcting too. Hard-delete is for secrets and wrong-brain imports, not for merely-wrong content.",
          json!({"id": {"type": "string"}, "hard": {"type": "boolean"}, "reason": {"type": "string"}}), json!(["id"])),
        t("feedback", "Report which records helped (used) or didn't (misleading|stale); drives the utility ranking prior. brain:ulid ids work sessionless.",
          json!({"ids": {"type": "array", "items": {"type": "string"}}, "outcome": {"type": "string"}, "note": {"type": "string"}}),
          json!(["ids", "outcome"])),
        t("suggest_brains", "Rank unattached brains for a query/task — the widen move.",
          json!({"query": {"type": "string"}, "task": {"type": "string"}}), json!([])),
        t("list_brains", "Registry listing with record counts and versions.", json!({}), json!([])),
        t("create_brain", "Create + register a brain (plan scope requires parent).",
          json!({"name": {"type": "string"}, "scope": {"type": "string"}, "parent": {"type": "string"}}), json!(["name"])),
        t("brain_status", "Counts by kind, staleness, tiers, journal head.",
          json!({"brain": {"type": "string"}}), json!(["brain"])),
        t("export_brain", "Export to a self-contained directory; audience=repo applies the privacy filter, tier=seed exports the corpus. layout=split writes one pretty-printed JSON file per record with a deterministic manifest — the git-native layout for checked-in knowledge brains (adds never conflict; same-record edits conflict reviewably).",
          json!({"brain": {"type": "string"}, "out": {"type": "string"}, "audience": {"type": "string", "enum": ["host", "repo"]}, "tier": {"type": "string"}, "layout": {"type": "string", "enum": ["jsonl", "split"]}}), json!(["brain"])),
        t("import_brain", "Import an export directory (merge|replace|reconcile); reads both jsonl and split layouts. merge: union by id, newer updated_at wins, tombstones win — idempotent. reconcile: the checked-in file is authoritative for records it contains (a human already resolved conflicts in git; updated_at must not overrule that) while local-only records are kept — the post-git-pull knowledge-repo sync mode. Knowledge-repo deletions travel as tombstones, never file removals.",
          json!({"brain": {"type": "string"}, "path": {"type": "string"}, "mode": {"type": "string", "enum": ["merge", "replace", "reconcile"]}}), json!(["brain", "path"])),
        t("import_corpus", "Bulk-ingest markdown sources at tier seed; frontmatter kind (skill/persona) honored — how toolbox/personas regions load.",
          json!({"brain": {"type": "string"}, "sources": {"type": "array", "items": {"type": "string"}}}), json!(["brain", "sources"])),
        t("maintenance", "Lifecycle mechanics (§12.1): op=candidates computes per-task queries (prune/dedupe/reground/synthesize/promote/dream/observe/deepen); op=apply commits validated batch verdicts with actor.job set.",
          json!({"brain": {"type": "string"}, "op": {"type": "string"}, "task": {"type": "string"}, "payload": {"type": "object"}}), json!(["brain", "task"])),
    ])
}

/// Write-surface scoping for job tokens (§7.3): a scoped runner writes only
/// inside its granted brains; registry-shaping and import/export stay with
/// the full host token (auto-create is interactive-only, §8.5). Reads pass —
/// the scope bounds what a runaway job can *touch*, not what it can see.
fn scope_permits(scope: &JobScope, name: &str, args: &Value) -> Result<(), String> {
    let in_scope = |b: &str| scope.brains.iter().any(|s| s == b);
    let arg_brain = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
    match name {
        "create_brain" | "import_brain" | "import_corpus" | "export_brain" => Err(format!(
            "{name} requires the host token (job scope covers {:?})",
            scope.brains
        )),
        "attach_brains" => {
            // Same extraction the handler uses (tools::strings) — divergence
            // between the scope gate's parse and the handler's parse is
            // exactly where scope bypasses breed.
            let brains = crate::tools::strings(args, "brains");
            if brains.is_empty() {
                return Err(format!(
                    "job tokens must attach their granted brains explicitly: {:?}",
                    scope.brains
                ));
            }
            for b in brains.iter().chain(arg_brain("write_target").iter()) {
                if !in_scope(b) {
                    return Err(format!(
                        "brain {b:?} is outside this job's scope {:?}",
                        scope.brains
                    ));
                }
            }
            Ok(())
        }
        // A job may reshape neither the sessions it rides (detach can flip
        // an interactive session's write_target) nor host-global state.
        "detach_brains" => Err("detach_brains requires the host token".into()),
        "maintenance"
            if args.get("task").and_then(Value::as_str) == Some("taxonomy")
                && args.get("op").and_then(Value::as_str) == Some("apply") =>
        {
            // taxonomy apply merges into the host-global taxonomy.toml —
            // outside any brain grant (§7.3: registry-shaping stays with the
            // full token).
            Err("maintenance task=taxonomy op=apply requires the host token".into())
        }
        "learn" | "maintenance" => match arg_brain("brain") {
            Some(b) if !in_scope(&b) => Err(format!(
                "brain {b:?} is outside this job's scope {:?}",
                scope.brains
            )),
            _ => Ok(()), // session-target writes: the session itself was scope-checked at attach
        },
        // `brain:ulid` refs carry their own brain context (sessionless
        // clients act on refs directly) — a prefixed ref must not let a job
        // token write outside its grant.
        "relearn" | "forget" | "feedback" => {
            let refs = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .into_iter()
                .chain(crate::tools::strings(args, "ids"));
            for r in refs {
                if let Some((brain, _)) = r.rsplit_once(':') {
                    if !in_scope(brain) {
                        return Err(format!(
                            "record ref {r:?} is outside this job's scope {:?}",
                            scope.brains
                        ));
                    }
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// One JSON-RPC request → one response value (None for notifications).
pub async fn dispatch(state: &Arc<AppState>, session: Option<&str>, req: &Value) -> Option<Value> {
    dispatch_scoped(state, session, None, req).await
}

pub async fn dispatch_scoped(
    state: &Arc<AppState>,
    session: Option<&str>,
    scope: Option<&JobScope>,
    req: &Value,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "braind", "version": env!("CARGO_PKG_VERSION")},
        })),
        "notifications/initialized" => return None,
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tool_catalog()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if let Some(scope) = scope {
                if let Err(reason) = scope_permits(scope, name, &args) {
                    return id.map(|id| {
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                            "content": [{"type": "text", "text": reason}],
                            "isError": true,
                        }})
                    });
                }
            }
            match call_tool(state, session, scope.map(|s| s.job.as_str()), name, &args).await {
                Ok(v) => Ok(json!({
                    "content": [{"type": "text", "text": v.to_string()}],
                    "structuredContent": v,
                    "isError": false,
                })),
                // Tool errors are results, not protocol errors (§9: machine-
                // readable reasons so retries can be conditional).
                Err(e) => Ok(json!({
                    "content": [{"type": "text", "text": e.to_string()}],
                    "isError": true,
                })),
            }
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };

    id.map(|id| match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, msg)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": msg}})
        }
    })
}

async fn mcp_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    // Bearer auth (§7.3): host token or a live scoped job token.
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    let scope = match state.auth(bearer).await {
        Some(AuthLevel::Full) => None,
        Some(AuthLevel::Job(s)) => Some(s),
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": "invalid bearer token"})),
            );
        }
    };
    let session = headers
        .get("x-braind-session")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // A job token may only ride sessions whose attach set — including the
    // write target, checked as defense in depth beside attach_brains' own
    // validation — lies inside its scope. Harvest requests carry interactive
    // session ids, and those must not become a write path out of scope (§7.3).
    if let (Some(scope), Some(sid)) = (&scope, &session) {
        if let Some(s) = state.session_peek(sid).await {
            if s.brains.iter().any(|b| !scope.brains.contains(b))
                || !scope.brains.contains(&s.write_target)
            {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({"error": "session attach set exceeds job token scope"})),
                );
            }
        }
    }

    // Streamable HTTP: single request or batch.
    let out = match &body {
        Value::Array(reqs) => {
            let mut results = Vec::new();
            for r in reqs {
                if let Some(resp) =
                    dispatch_scoped(&state, session.as_deref(), scope.as_ref(), r).await
                {
                    results.push(resp);
                }
            }
            json!(results)
        }
        req => dispatch_scoped(&state, session.as_deref(), scope.as_ref(), req)
            .await
            .unwrap_or(json!(null)),
    };
    (StatusCode::OK, Json(out))
}

async fn healthz() -> &'static str {
    "ok"
}

/// §1g mint request: the external overseer (or any host-token holder) asks the
/// daemon for a job token scoped to `brains`. Job tokens live only in the
/// daemon's memory (state.rs), so they can't be pre-provisioned by `brainctl`
/// or install.sh — this endpoint is the only way to obtain one.
#[derive(serde::Deserialize)]
struct MintRequest {
    job: String,
    brains: Vec<String>,
    #[serde(default = "default_mint_ttl")]
    ttl_secs: u64,
}

fn default_mint_ttl() -> u64 {
    3600
}

/// Host-token-gated core of `/mint-job-token` (§1g), split from the HTTP glue
/// so the auth gate is unit-testable without standing up axum. TTL is clamped
/// to [60s, 1d] so a typo can neither expire instantly nor mint an eternal
/// token.
pub async fn mint_scoped_token(
    state: &Arc<AppState>,
    bearer: &str,
    job: &str,
    brains: Vec<String>,
    ttl_secs: u64,
) -> Result<String, (StatusCode, String)> {
    if !matches!(state.auth(bearer).await, Some(AuthLevel::Full)) {
        return Err((
            StatusCode::UNAUTHORIZED,
            "mint-job-token requires the host token".into(),
        ));
    }
    if job.is_empty() || brains.iter().any(String::is_empty) || brains.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "job and a non-empty brains list are required".into(),
        ));
    }
    let ttl = std::time::Duration::from_secs(ttl_secs.clamp(60, 86_400));
    Ok(state.mint_job_token(job, brains, ttl).await)
}

async fn mint_job_token_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    // Raw body, not `Json<…>`: auth is checked before parsing so a bad token is
    // a clean 401 regardless of content-type/shape, never a 415/400 that leaks
    // "the body was the problem" to an unauthenticated caller.
    body: String,
) -> impl IntoResponse {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !matches!(state.auth(bearer).await, Some(AuthLevel::Full)) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "mint-job-token requires the host token"})),
        );
    }
    let Ok(req) = serde_json::from_str::<MintRequest>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "expected {job, brains, ttl_secs?}"})),
        );
    };
    match mint_scoped_token(&state, bearer, &req.job, req.brains, req.ttl_secs).await {
        Ok(token) => (
            StatusCode::OK,
            Json(json!({"token": token, "job": req.job})),
        ),
        Err((code, msg)) => (code, Json(json!({"error": msg}))),
    }
}

/// Bearer-gated (§7.3 threat model is other local users on a shared host,
/// and brain names are often project identifiers): scrapers configure
/// `bearer_token`, /healthz stays open for liveness.
async fn metrics(State(state): State<Arc<AppState>>, headers: HeaderMap) -> impl IntoResponse {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if state.auth(bearer).await.is_none() {
        return (StatusCode::UNAUTHORIZED, "invalid bearer token\n".into());
    }
    let brains = state.registry.list().await;
    let mut out = format!("braind_brains {}\n", brains.len());
    for name in brains {
        if let Ok(b) = state.registry.get(&name).await {
            out.push_str(&format!(
                "braind_brain_version{{brain=\"{name}\"}} {}\n",
                b.version().await
            ));
        }
    }
    (StatusCode::OK, out)
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/mcp", post(mcp_handler))
        .route("/mint-job-token", post(mint_job_token_handler))
        .route("/healthz", get(healthz))
        .route("/metrics", get(metrics))
        .with_state(state)
}
