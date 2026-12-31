//! `braind markdown export|import|extract` (M11 adoption surface):
//! the daemon-facing wiring over brain-core's portability core.
//!
//! Surface choice: a CLI, not a new MCP verb. A 13th wire verb would
//! pay the M2 schema tax in every session, need a new gRPC RPC, and
//! churn the tools-list golden; the CLI follows `braind corpus
//! import` (daemon client over [`crate::corpus::Caller`]) for import
//! and `braind reembed --dry-run` (standalone read, no lock, no
//! models) for export. Extraction is purely local file work.
//!
//! Import goes through the normal `learn`/`relearn` verbs — standards
//! checks, evidence re-resolution and chunking apply there; this
//! module provides no side door into storage. Changed-since-export
//! and tombstone imports refuse loudly naming the ref, never
//! last-write-wins. Extraction proposes candidates only; persisting
//! requires an explicit `learn`.

use std::path::{Path, PathBuf};

use brain_core::HostOrigin;
use brain_core::{
    export_markdown, filter_subset_window, parse_markdown, plan_import, plan_import_for,
    validate_import, ExtractionConfig, ImportPlan, MarkdownRecord,
};
use brain_store::BraindHome;
use serde::Serialize;
use serde_json::{json, Value};

use brain_core::BrainName;

use crate::corpus::Caller;

/// Current (max-rev, non-tombstoned) rows as Markdown records,
/// sorted by title — the shared export shape for the standalone
/// reader and the daemon-state reader.
pub fn current_records(
    brain: &str,
    rows: Vec<brain_store::RecordRow>,
    origin: &HostOrigin,
) -> Vec<MarkdownRecord> {
    let mut latest: std::collections::HashMap<String, brain_store::RecordRow> =
        std::collections::HashMap::new();
    for r in rows {
        let e = latest
            .entry(r.entity_id.clone())
            .or_insert_with(|| r.clone());
        if r.rev > e.rev {
            *e = r;
        }
    }
    let mut out: Vec<MarkdownRecord> = latest
        .into_values()
        .filter(|r| !r.tombstone)
        .map(|r| MarkdownRecord {
            source_ref: Some(format!("{brain}:{}", r.entity_id)),
            title: r.title,
            kind: r.kind,
            topics: r.topics,
            tags: r.tags,
            evidence: serde_json::from_str(&r.evidence).unwrap_or_default(),
            body: r.body,
            confidence: Some(r.confidence),
            tier: Some(r.tier),
            links: r.links,
            created_at: Some(r.created_at),
            query: r.query.map(|q| localize_query_brain(&q, origin)),
        })
        .collect();
    out.sort_by(|a, b| a.title.cmp(&b.title));
    out
}

/// Stored view queries name their brain canonically
/// (`user/host/<local>`); the follow view spells it locally. Rewrite
/// through the daemon's exact [`BrainName::localize`] contract
/// against this host's origin: only THIS host's prefix strips, so
/// cross-brain same-host targets localize and foreign-origin or
/// nested-suffix targets are never corrupted.
fn localize_query_brain(query: &str, origin: &HostOrigin) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(query) else {
        return query.to_string();
    };
    if let Some(stored) = v.get("brain").and_then(Value::as_str) {
        if let Ok(parsed) = BrainName::parse(stored) {
            v["brain"] = json!(parsed.localize(origin).to_string());
        }
    }
    v.to_string()
}

/// Standalone export (the `reembed --dry-run` pattern): read the
/// partition directly, no daemon lock, no models. A mid-reembed
/// brain is refused, never read half-swapped.
pub async fn export_at(
    home: &BraindHome,
    name: &BrainName,
    topic: Option<&str>,
    since: Option<&str>,
) -> Result<Vec<MarkdownRecord>, String> {
    let dir = home.brain_dir(name);
    if dir.join(crate::reembed::REEMBED_OLD).exists() {
        return Err(format!(
            "{name}: an interrupted `braind reembed` left {} — run `braind reembed {name}` (daemon stopped) to finish it",
            crate::reembed::REEMBED_OLD
        ));
    }
    if !dir.exists() {
        return Err(format!("no brain {name:?} under {}", home.root().display()));
    }
    // `--since` must be a real RFC3339 instant: refuse malformed
    // values loudly instead of silently exporting an empty window.
    let since = match since {
        None => None,
        Some(s) => Some(
            chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| format!("--since {s:?} is not RFC3339: {e}"))?
                .to_rfc3339(),
        ),
    };
    // Origin-aware localize: resolve this host's origin exactly as
    // the daemon does (config.toml in the home, env fallback).
    let config = crate::config::Config::load(home.root())?;
    let origin = crate::state::resolve_origin(&config).map_err(|e| format!("{name}: {e}"))?;
    // Validate the partition read-only first (no WAL/DDL side effects),
    // exactly as knowledge-sync does; a brain without a Lance store yet
    // exports empty instead of letting lancedb::connect create one.
    brain_store::Partition::manifest_readonly(&dir).map_err(|e| format!("{name}: {e}"))?;
    let lance_dir = dir.join(brain_store::partition::LANCE_DIR);
    if !lance_dir.exists() {
        return Ok(Vec::new());
    }
    let rows = brain_store::knowledge::scan_all_records(&lance_dir)
        .await
        .map_err(|e| format!("{name}: reading records: {e}"))?;
    let all = current_records(&name.to_string(), rows, &origin);
    Ok(filter_subset_window(&all, topic, since.as_deref())
        .into_iter()
        .cloned()
        .collect())
}

fn slug(title: &str) -> String {
    let s: String = title
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() {
        "record".into()
    } else {
        s.chars().take(48).collect()
    }
}

/// One exported file: deterministic name + Markdown text.
pub fn export_files(records: &[MarkdownRecord]) -> Vec<(String, String)> {
    records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                format!("{:03}-{}.md", i + 1, slug(&r.title)),
                export_markdown(r),
            )
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct MarkdownImportOptions {
    pub brain: String,
    pub create: bool,
    pub description: Option<String>,
    pub strict: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MarkdownImportReport {
    pub file: String,
    pub title: String,
    /// `learned` | `updated` | `unchanged`
    pub outcome: &'static str,
    pub refs: Vec<String>,
}

/// The record a duplicate-title refusal names (`(ref: …)`, last
/// occurrence — the corpus convention).
fn holder_of(err: &str) -> Option<String> {
    let start = err.rfind("(ref: ")? + "(ref: ".len();
    let end = err[start..].find(')')? + start;
    Some(err[start..end].to_string())
}

/// A `record` follow under a budget that holds any record: the comparison
/// needs the whole body and evidence, not a page of them.
fn whole_record(r#ref: &str) -> Value {
    json!({ "ref": r#ref, "view": "record", "budget_tokens": u32::MAX })
}

/// The current record a `think` record-follow returns, as a
/// MarkdownRecord; `None` when the ref is tombstoned or missing.
pub(crate) fn current_from_follow(v: &Value, fallback_ref: &str) -> Option<MarkdownRecord> {
    if v.get("tombstoned").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let title = v.get("title")?.as_str()?.to_string();
    Some(MarkdownRecord {
        source_ref: Some(
            v.get("ref")
                .and_then(Value::as_str)
                .unwrap_or(fallback_ref)
                .to_string(),
        ),
        title,
        kind: v
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("fact")
            .to_string(),
        topics: serde_json::from_value(v.get("topics").cloned().unwrap_or(json!([])))
            .unwrap_or_default(),
        tags: serde_json::from_value(v.get("tags").cloned().unwrap_or(json!([])))
            .unwrap_or_default(),
        evidence: serde_json::from_value(v.get("evidence").cloned().unwrap_or(json!([])))
            .unwrap_or_default(),
        body: v
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        confidence: v
            .get("confidence")
            .and_then(Value::as_f64)
            .map(|c| c as f32),
        tier: v.get("tier").and_then(Value::as_str).map(str::to_string),
        links: serde_json::from_value(v.get("links").cloned().unwrap_or(json!([])))
            .unwrap_or_default(),
        created_at: v
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        query: v.get("query").and_then(|q| {
            if q.is_null() {
                None
            } else {
                Some(q.to_string())
            }
        }),
    })
}

/// `kind`/`tier` are immutable on revision (relearn cannot change
/// them): an edit to either must refuse loudly instead of reporting
/// `updated` while silently keeping the stored values.
fn check_immutable(rec: &MarkdownRecord, cur: Option<&MarkdownRecord>) -> Result<(), String> {
    let Some(cur) = cur else { return Ok(()) };
    check_fixed_fields(&rec.kind, rec.tier.as_deref(), cur)
}

/// The immutability check on a file's declared values, shared with the
/// seed importer. A file that names no tier keeps the stored one.
pub(crate) fn check_fixed_fields(
    kind: &str,
    tier: Option<&str>,
    cur: &MarkdownRecord,
) -> Result<(), String> {
    if kind != cur.kind {
        return Err(format!(
            "kind is immutable on revision (file has {kind:?}, stored {:?}) — forget and re-learn to change it",
            cur.kind
        ));
    }
    if tier.is_some() && tier != cur.tier.as_deref() {
        return Err(format!(
            "tier is immutable on revision (file has {tier:?}, stored {:?}) — forget and re-learn to change it",
            cur.tier
        ));
    }
    Ok(())
}

/// Import parsed Markdown files into `opts.brain` through the wire
/// verbs. Stops at the first refusal/conflict, naming the file and
/// the conflicting ref (earlier files stay; a rerun skips them as
/// `unchanged` or `exists`-equivalent via the hash check).
pub async fn import_markdown(
    caller: &mut dyn Caller,
    files: &[(String, String)],
    opts: &MarkdownImportOptions,
) -> Result<Vec<MarkdownImportReport>, String> {
    if opts.create {
        caller
            .call(
                "attach",
                json!({ "brains": [opts.brain], "create": true,
                        "description": opts.description.clone().unwrap_or_default() }),
            )
            .await?;
    }
    let mut reports = Vec::new();
    for (file, text) in files {
        let fail = |e: String| format!("{file}: {e}");
        let (rec, exported_hash) = parse_markdown(text).map_err(|e| fail(e.to_string()))?;
        validate_import(&rec, opts.strict).map_err(|e| fail(e.to_string()))?;
        // Current state of the named target, through the daemon —
        // only when the file's source brain IS the destination: a
        // cross-brain ref names the source's record, not a dest one.
        let same_brain = rec
            .source_ref
            .as_deref()
            .is_some_and(|t| t.rsplit_once(':').map(|(b, _)| b) == Some(opts.brain.as_str()));
        let current = match (&rec.source_ref, same_brain) {
            (Some(target), true) => match caller.call("think", whole_record(target)).await {
                Ok(v) => current_from_follow(&v, target),
                Err(e)
                    if e.contains("no record ")
                        || e.contains("brain not found")
                        || e.contains("not found:") =>
                {
                    None
                }
                Err(e) => return Err(fail(e)),
            },
            _ => None,
        };
        let evidence = serde_json::to_value(&rec.evidence).unwrap_or(json!([]));
        // A malformed query edit must refuse loudly, never silently
        // fall back to the stored query on update.
        let query = match rec.query.as_deref() {
            None => None,
            Some(q) => Some(
                serde_json::from_str::<Value>(q)
                    .map_err(|e| fail(format!("query is not valid JSON: {e}")))?,
            ),
        };
        match plan_import_for(
            &rec,
            exported_hash.as_deref(),
            &opts.brain,
            current.as_ref(),
        ) {
            ImportPlan::Conflict { target_ref, detail } => {
                return Err(fail(format!(
                    "import conflict for {target_ref}: {detail} — refusing, never last-write-wins"
                )));
            }
            ImportPlan::Unchanged { target_ref } => reports.push(MarkdownImportReport {
                file: file.clone(),
                title: rec.title.clone(),
                outcome: "unchanged",
                refs: vec![target_ref],
            }),
            ImportPlan::Create => {
                let mut args = json!({
                    "brain": opts.brain, "title": rec.title, "kind": rec.kind,
                    "body": rec.body, "topics": rec.topics, "tags": rec.tags,
                    "evidence": evidence, "links": rec.links,
                    "strict": opts.strict,
                });
                if let Some(c) = rec.confidence {
                    args["confidence"] = json!(c);
                }
                if let Some(t) = &rec.tier {
                    args["tier"] = json!(t);
                }
                if let Some(q) = &query {
                    args["query"] = q.clone();
                }
                let v = match caller.call("learn", args).await {
                    Ok(v) => v,
                    Err(e) if e.contains("already exists") => {
                        // Cross-brain / ref-less rerun: the duplicate
                        // refusal names the dest holder; plan against
                        // it (hash compare) instead of blindly failing.
                        let holder = holder_of(&e).ok_or_else(|| fail(e.clone()))?;
                        let hv = caller
                            .call("think", whole_record(&holder))
                            .await
                            .map_err(fail)?;
                        let cur = current_from_follow(&hv, &holder);
                        let plan = plan_import(&rec, exported_hash.as_deref(), cur.as_ref());
                        match plan {
                            ImportPlan::Unchanged { .. } => {
                                reports.push(MarkdownImportReport {
                                    file: file.clone(),
                                    title: rec.title.clone(),
                                    outcome: "unchanged",
                                    refs: vec![holder],
                                });
                                continue;
                            }
                            ImportPlan::Conflict { detail, .. } => {
                                return Err(fail(format!(
                                    "import conflict for {holder}: {detail} — refusing, never last-write-wins"
                                )));
                            }
                            ImportPlan::Update { .. } => {
                                check_immutable(&rec, cur.as_ref()).map_err(fail)?;
                                let mut changes = json!({
                                    "body": rec.body, "title": rec.title,
                                    "topics": rec.topics, "tags": rec.tags,
                                    "evidence": evidence, "links": rec.links,
                                });
                                if let Some(c) = rec.confidence {
                                    changes["confidence"] = json!(c);
                                }
                                if let Some(q) = query.clone() {
                                    changes["query"] = q;
                                }
                                caller
                                    .call(
                                        "relearn",
                                        json!({ "ref": holder, "reason": format!("markdown import {file}"),
                                                "strict": opts.strict, "changes": changes }),
                                    )
                                    .await
                                    .map_err(fail)?;
                                reports.push(MarkdownImportReport {
                                    file: file.clone(),
                                    title: rec.title.clone(),
                                    outcome: "updated",
                                    refs: vec![holder],
                                });
                                continue;
                            }
                            ImportPlan::Create => return Err(fail(e)),
                        }
                    }
                    Err(e) => return Err(fail(e)),
                };
                let r = v["ref"]
                    .as_str()
                    .ok_or_else(|| fail("learn returned no ref".into()))?;
                reports.push(MarkdownImportReport {
                    file: file.clone(),
                    title: rec.title.clone(),
                    outcome: "learned",
                    refs: vec![r.to_string()],
                });
            }
            ImportPlan::Update { target_ref } => {
                check_immutable(&rec, current.as_ref()).map_err(fail)?;
                let mut changes = json!({
                    "body": rec.body, "title": rec.title, "topics": rec.topics,
                    "tags": rec.tags, "evidence": evidence, "links": rec.links,
                });
                if let Some(c) = rec.confidence {
                    changes["confidence"] = json!(c);
                }
                if let Some(q) = query {
                    changes["query"] = q;
                }
                caller
                    .call(
                        "relearn",
                        json!({ "ref": target_ref, "reason": format!("markdown import {file}"),
                                "strict": opts.strict, "changes": changes }),
                    )
                    .await
                    .map_err(fail)?;
                reports.push(MarkdownImportReport {
                    file: file.clone(),
                    title: rec.title.clone(),
                    outcome: "updated",
                    refs: vec![target_ref],
                });
            }
        }
    }
    Ok(reports)
}

/// Collect `.md` files (files or directories, recursively), README
/// excluded — the corpus `collect` convention.
pub fn collect_markdown(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    crate::corpus::collect(paths)
}

/// Extraction config from CLI choices: off unless `--enable`;
/// the shipped heuristic is the only available local model — any
/// other named model is unavailable and refuses loudly.
pub fn extraction_config(enable: bool, model: &str, revision: &str) -> ExtractionConfig {
    ExtractionConfig {
        enabled: enable,
        available: enable && model == brain_core::ExtractionConfig::default().model,
        model: model.to_string(),
        revision: revision.to_string(),
    }
}

/// Read one document file for extraction.
pub fn read_document(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extraction_config_is_off_by_default_and_unknown_models_unavailable() {
        let off = extraction_config(false, "local-heuristic", "v1");
        assert!(!off.enabled && !off.available);
        let on = extraction_config(true, "local-heuristic", "v1");
        assert!(on.enabled && on.available);
        let other = extraction_config(true, "some-llm", "r1");
        assert!(other.enabled && !other.available);
    }

    #[test]
    fn immutable_kind_tier_edits_refuse_and_query_brain_localizes() {
        let v = json!({ "ref": "b:E1", "title": "t", "kind": "fact", "tier": "learned",
                        "topics": [], "tags": [], "confidence": 0.5,
                        "body": "body", "evidence": [], "links": [],
                        "created_at": "2026-01-01T00:00:00Z", "tombstoned": false });
        let cur = current_from_follow(&v, "b:E1").unwrap();
        let mut rec = cur.clone();
        assert!(check_immutable(&rec, Some(&cur)).is_ok());
        rec.kind = "decision".into();
        assert!(check_immutable(&rec, Some(&cur))
            .unwrap_err()
            .contains("kind is immutable"));
        rec.kind = "fact".into();
        rec.tier = Some("seed".into());
        assert!(check_immutable(&rec, Some(&cur))
            .unwrap_err()
            .contains("tier is immutable"));
        // Exact BrainName::localize(origin) outcomes (parsed equality).
        let origin = HostOrigin::new("tester", "testhost").unwrap();
        let brain_of = |q: &str| -> String {
            serde_json::from_str::<Value>(&localize_query_brain(q, &origin)).unwrap()["brain"]
                .as_str()
                .unwrap()
                .to_string()
        };
        // Self-brain canonical -> local.
        assert_eq!(
            brain_of("{\"brain\":\"tester/testhost/plan/foo\",\"sql\":\"SELECT 1\"}"),
            "plan/foo"
        );
        // Same-host cross-brain -> localized (no leftover prefix).
        assert_eq!(
            brain_of("{\"brain\":\"tester/testhost/plan/bar\",\"sql\":\"SELECT 1\"}"),
            "plan/bar"
        );
        // Foreign origin preserved verbatim.
        assert_eq!(
            brain_of("{\"brain\":\"alice/remote/plan/foo\",\"sql\":\"SELECT 1\"}"),
            "alice/remote/plan/foo"
        );
        // Already-local name passes through.
        assert_eq!(
            brain_of("{\"brain\":\"plan/foo\",\"sql\":\"SELECT 1\"}"),
            "plan/foo"
        );
    }

    #[test]
    fn follow_record_maps_fields_and_tombstone_is_none() {
        let v = json!({ "ref": "b:E1", "title": "t", "kind": "fact", "tier": "learned",
                        "topics": ["ops"], "tags": [], "confidence": 0.5,
                        "body": "body", "evidence": [], "links": [],
                        "created_at": "2026-01-01T00:00:00Z", "tombstoned": false });
        let r = current_from_follow(&v, "b:E1").unwrap();
        assert_eq!(r.title, "t");
        assert_eq!(r.source_ref.as_deref(), Some("b:E1"));
        let mut t = v.clone();
        t["tombstoned"] = json!(true);
        assert!(current_from_follow(&t, "b:E1").is_none());
    }
}
