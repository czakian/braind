//! M11 portability core: Markdown round-trip (export/import planning)
//! and optional local extraction (proposals only).
//!
//! Export is plain data with no daemon dependency. Import is *planned*
//! here and must be executed by the caller through the normal `learn` /
//! `relearn` path — standards checks, evidence resolution and chunking
//! all apply there; this module provides no side door into storage.
//! Changed-since-export imports refuse loudly (never last-write-wins).
//! Extraction is off by default, local-only, and never persists: it
//! emits candidates in `learn` shape that a human/agent must explicitly
//! learn. Candidates carry `needs_evidence` until grounded (§8.4).

use sha2::{Digest, Sha256};

use crate::record::{Evidence, Kind};
use crate::standards::{self, Policy, Verdict, Violation};

/// One record as exported Markdown (frontmatter + body).
#[derive(Debug, Clone, PartialEq)]
pub struct MarkdownRecord {
    /// `brain:entity` the record was exported from; `None` = new record.
    pub source_ref: Option<String>,
    pub title: String,
    /// Wire kind name (`fact`, `procedure`, ...).
    pub kind: String,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub body: String,
    pub confidence: Option<f32>,
    pub tier: Option<String>,
    /// (rel, pointer) edges, preserved verbatim.
    pub links: Vec<(String, String)>,
    /// ISO timestamp of the current version (window subsetting).
    pub created_at: Option<String>,
    /// Raw `ViewQuery` JSON for kind view; other kinds carry `None`.
    pub query: Option<String>,
}

impl Default for MarkdownRecord {
    fn default() -> Self {
        Self {
            source_ref: None,
            title: String::new(),
            kind: "fact".into(),
            topics: Vec::new(),
            tags: Vec::new(),
            evidence: Vec::new(),
            body: String::new(),
            confidence: None,
            tier: None,
            links: Vec::new(),
            created_at: None,
            query: None,
        }
    }
}

impl MarkdownRecord {
    /// SHA-256 over the canonical content (everything except the hash
    /// itself). Stable across serialisation round-trips.
    pub fn content_hash(&self) -> String {
        let ev = serde_json::to_string(&self.evidence).unwrap_or_default();
        let links = serde_json::to_string(&self.links).unwrap_or_default();
        let parts = [
            self.title.clone(),
            self.kind.clone(),
            self.topics.join(","),
            self.tags.join(","),
            ev,
            self.body.trim_end().to_string(),
            self.confidence.map(|c| c.to_string()).unwrap_or_default(),
            self.tier.clone().unwrap_or_default(),
            links,
            canonical_query(&self.query),
        ];
        let canonical = parts.join("\0");
        let digest = Sha256::digest(canonical.as_bytes());
        format!("sha256:{}", hex(&digest))
    }
}

/// Canonical form of a stored view query for hashing: export reads
/// the stored (canonical-brain, struct-ordered) JSON while import's
/// follow view returns a localized, Value-ordered spelling of the
/// same query. Hashing the raw string would make every view record
/// falsely conflict on re-import, so hash brain-local-name + sql +
/// params instead. Unparseable queries hash verbatim (import refuses
/// them loudly before planning).
fn canonical_query(query: &Option<String>) -> String {
    let Some(raw) = query else {
        return String::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return raw.clone();
    };
    // Full brain spelling: both construction sites (export and
    // follow) localize it to the same local name first, so no
    // prefix stripping is needed (or safe) here.
    let brain = v
        .get("brain")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let sql = v
        .get("sql")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let params = v
        .get("params")
        .map(|p| serde_json::to_string(p).unwrap_or_default())
        .unwrap_or_default();
    format!("{brain}\0{sql}\0{params}")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MarkdownError {
    #[error("markdown has no frontmatter (expected leading ---)")]
    NoFrontmatter,
    #[error("frontmatter is not closed (missing second ---)")]
    UnclosedFrontmatter,
    #[error("frontmatter missing required field {0:?}")]
    MissingField(&'static str),
    #[error("frontmatter field {field:?} is malformed: {detail}")]
    BadField { field: &'static str, detail: String },
    #[error("unknown kind {0:?}")]
    UnknownKind(String),
}

/// Serialise to human-editable Markdown. Frontmatter values are JSON
/// scalars/arrays on single lines (a YAML subset), so no YAML crate is
/// needed and parsing is exact.
pub fn export_markdown(r: &MarkdownRecord) -> String {
    let j = |v: &serde_json::Value| serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    let mut s = String::from("---\n");
    if let Some(rf) = &r.source_ref {
        s.push_str(&format!("braind_ref: {}\n", j(&serde_json::json!(rf))));
    }
    s.push_str(&format!(
        "braind_hash: {}\n",
        j(&serde_json::json!(r.content_hash()))
    ));
    s.push_str(&format!("title: {}\n", j(&serde_json::json!(r.title))));
    s.push_str(&format!("kind: {}\n", j(&serde_json::json!(r.kind))));
    s.push_str(&format!("topics: {}\n", j(&serde_json::json!(r.topics))));
    s.push_str(&format!("tags: {}\n", j(&serde_json::json!(r.tags))));
    let ev = serde_json::to_value(&r.evidence).unwrap_or(serde_json::Value::Null);
    s.push_str(&format!("evidence: {}\n", j(&ev)));
    if let Some(c) = r.confidence {
        s.push_str(&format!("confidence: {}\n", j(&serde_json::json!(c))));
    }
    if let Some(t) = &r.tier {
        s.push_str(&format!("tier: {}\n", j(&serde_json::json!(t))));
    }
    let lk = serde_json::to_value(&r.links).unwrap_or(serde_json::Value::Null);
    s.push_str(&format!("links: {}\n", j(&lk)));
    if let Some(c) = &r.created_at {
        s.push_str(&format!("created_at: {}\n", j(&serde_json::json!(c))));
    }
    if let Some(q) = &r.query {
        s.push_str(&format!("query: {}\n", j(&serde_json::json!(q))));
    }
    s.push_str("---\n");
    s.push_str(r.body.trim_end());
    s.push('\n');
    s
}

/// Parse exported (possibly hand-edited) Markdown. The hash recorded at
/// export is returned separately so import planning can detect edits
/// to the *source* since export; the record's own `content_hash()`
/// reflects the file as presented.
pub fn parse_markdown(text: &str) -> Result<(MarkdownRecord, Option<String>), MarkdownError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err(MarkdownError::NoFrontmatter);
    }
    const KNOWN: &[&str] = &[
        "braind_ref",
        "braind_hash",
        "title",
        "kind",
        "topics",
        "tags",
        "evidence",
        "confidence",
        "tier",
        "links",
        "created_at",
        "query",
    ];
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err(MarkdownError::BadField {
                field: "frontmatter",
                detail: format!("malformed line {line:?}"),
            });
        };
        let k = k.trim().to_string();
        if !KNOWN.contains(&k.as_str()) {
            return Err(MarkdownError::BadField {
                field: "frontmatter",
                detail: format!("unknown key {k:?}"),
            });
        }
        if fields.iter().any(|(ek, _)| *ek == k) {
            return Err(MarkdownError::BadField {
                field: "frontmatter",
                detail: format!("duplicate key {k:?}"),
            });
        }
        fields.push((k, v.trim().to_string()));
    }
    if !closed {
        return Err(MarkdownError::UnclosedFrontmatter);
    }
    let body: String = lines.collect::<Vec<_>>().join("\n");
    let get = |name: &'static str| -> Result<String, MarkdownError> {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .ok_or(MarkdownError::MissingField(name))
    };
    // Quoted JSON strings parse exactly; unquoted scalars are accepted
    // as plain strings (corpus.rs value_of convention) so hand edits
    // that drop quotes still parse.
    let as_str = |name: &'static str, raw: &str| -> Result<String, MarkdownError> {
        if raw.starts_with('"') {
            serde_json::from_str::<String>(raw).map_err(|e| MarkdownError::BadField {
                field: name,
                detail: e.to_string(),
            })
        } else {
            Ok(raw.to_string())
        }
    };
    let as_vec = |name: &'static str, raw: &str| -> Result<Vec<String>, MarkdownError> {
        serde_json::from_str::<Vec<String>>(raw).map_err(|e| MarkdownError::BadField {
            field: name,
            detail: e.to_string(),
        })
    };
    let title = as_str("title", &get("title")?)?;
    if title.trim().is_empty() {
        return Err(MarkdownError::BadField {
            field: "title",
            detail: "empty title".into(),
        });
    }
    let kind = as_str("kind", &get("kind")?)?;
    parse_kind(&kind)?;
    let topics = as_vec("topics", &get("topics").unwrap_or_else(|_| "[]".into()))?;
    let tags = as_vec("tags", &get("tags").unwrap_or_else(|_| "[]".into()))?;
    let evidence_raw = get("evidence").unwrap_or_else(|_| "[]".into());
    let evidence: Vec<Evidence> =
        serde_json::from_str(&evidence_raw).map_err(|e| MarkdownError::BadField {
            field: "evidence",
            detail: e.to_string(),
        })?;
    let source_ref = match fields.iter().find(|(k, _)| k == "braind_ref") {
        Some((_, v)) => Some(as_str("braind_ref", v)?),
        None => None,
    };
    let exported_hash = match fields.iter().find(|(k, _)| k == "braind_hash") {
        Some((_, v)) => Some(as_str("braind_hash", v)?),
        None => None,
    };
    if source_ref.as_deref().is_some_and(|r| r.trim().is_empty())
        || exported_hash
            .as_deref()
            .is_some_and(|h| h.trim().is_empty())
    {
        return Err(MarkdownError::BadField {
            field: "braind_ref",
            detail: "empty braind_ref or braind_hash".into(),
        });
    }
    if source_ref.is_some() && exported_hash.is_none() {
        return Err(MarkdownError::BadField {
            field: "braind_hash",
            detail: "braind_ref present without braind_hash".into(),
        });
    }
    let opt_str = |name: &'static str| -> Result<Option<String>, MarkdownError> {
        match fields.iter().find(|(k, _)| k == name) {
            Some((_, v)) => Ok(Some(as_str(name, v)?)),
            None => Ok(None),
        }
    };
    let confidence = match fields.iter().find(|(k, _)| k == "confidence") {
        Some((_, v)) => {
            let c = v.parse::<f32>().map_err(|e| MarkdownError::BadField {
                field: "confidence",
                detail: e.to_string(),
            })?;
            if !c.is_finite() || !(0.0..=1.0).contains(&c) {
                return Err(MarkdownError::BadField {
                    field: "confidence",
                    detail: format!("confidence {c} not finite in [0,1]"),
                });
            }
            Some(c)
        }
        None => None,
    };
    let links: Vec<(String, String)> = match fields.iter().find(|(k, _)| k == "links") {
        Some((_, v)) => serde_json::from_str(v).map_err(|e| MarkdownError::BadField {
            field: "links",
            detail: e.to_string(),
        })?,
        None => Vec::new(),
    };
    Ok((
        MarkdownRecord {
            source_ref,
            title,
            kind,
            topics,
            tags,
            evidence,
            body: body.trim_end().to_string(),
            confidence,
            tier: opt_str("tier")?,
            links,
            created_at: opt_str("created_at")?,
            query: opt_str("query")?,
        },
        exported_hash,
    ))
}

pub fn parse_kind(name: &str) -> Result<Kind, MarkdownError> {
    Ok(match name {
        "fact" => Kind::Fact,
        "procedure" => Kind::Procedure,
        "insight" => Kind::Insight,
        "decision" => Kind::Decision,
        "metric" => Kind::Metric,
        "episode" => Kind::Episode,
        "source" => Kind::Source,
        "skill" => Kind::Skill,
        "persona" => Kind::Persona,
        "view" => Kind::View,
        other => return Err(MarkdownError::UnknownKind(other.to_string())),
    })
}

/// Subset selection for export: segment-aware topic prefix and/or a
/// `created_at` window floor (all records when both are `None`).
/// Order preserved.
pub fn filter_subset<'a>(
    records: &'a [MarkdownRecord],
    topic_prefix: Option<&str>,
) -> Vec<&'a MarkdownRecord> {
    filter_subset_window(records, topic_prefix, None)
}

pub fn filter_subset_window<'a>(
    records: &'a [MarkdownRecord],
    topic_prefix: Option<&str>,
    created_since: Option<&str>,
) -> Vec<&'a MarkdownRecord> {
    records
        .iter()
        .filter(|r| {
            let topic_ok = match topic_prefix {
                None => true,
                Some(p) => {
                    let p = p.trim_end_matches('/');
                    r.topics
                        .iter()
                        .any(|t| t == p || t.starts_with(&format!("{p}/")))
                }
            };
            let window_ok = match created_since {
                None => true,
                Some(since) => r.created_at.as_deref().is_some_and(|c| {
                    // Compare instants, not strings: RFC3339 spellings
                    // (whole-second Z, fractional, offsets) order
                    // differently lexicographically.
                    match (
                        chrono::DateTime::parse_from_rfc3339(c),
                        chrono::DateTime::parse_from_rfc3339(since),
                    ) {
                        (Ok(created), Ok(since)) => created >= since,
                        _ => c >= since,
                    }
                }),
            };
            topic_ok && window_ok
        })
        .collect()
}

/// What an import should do. Executed by the caller via learn/relearn.
#[derive(Debug, Clone, PartialEq)]
pub enum ImportPlan {
    Create,
    Update {
        target_ref: String,
    },
    Unchanged {
        target_ref: String,
    },
    /// Source changed since export (or target missing): refuse loudly,
    /// naming the conflicting ref. Never last-write-wins.
    Conflict {
        target_ref: String,
        detail: String,
    },
}

/// Plan one import. `current` is the target brain's current record for
/// `parsed.source_ref` (its live content), if it exists. `exported_hash`
/// is the hash recorded in the file at export time.
pub fn plan_import(
    parsed: &MarkdownRecord,
    exported_hash: Option<&str>,
    current: Option<&MarkdownRecord>,
) -> ImportPlan {
    let Some(target) = &parsed.source_ref else {
        return ImportPlan::Create;
    };
    // No current record for this ref in the destination (fresh brain,
    // or a different brain): this is a create with provenance, giving a
    // new entity id — round-trip equivalence is modulo new ids.
    let Some(cur) = current else {
        return ImportPlan::Create;
    };
    let cur_hash = cur.content_hash();
    // A file naming an existing target without its export hash cannot
    // prove it is not stale: refuse, never last-write-wins.
    let Some(exp) = exported_hash else {
        return ImportPlan::Conflict {
            target_ref: target.clone(),
            detail: "missing braind_hash for an existing target record".into(),
        };
    };
    if exp != cur_hash {
        return ImportPlan::Conflict {
            target_ref: target.clone(),
            detail: format!("source changed since export: exported {exp}, current {cur_hash}"),
        };
    }
    if parsed.content_hash() == cur_hash {
        ImportPlan::Unchanged {
            target_ref: target.clone(),
        }
    } else {
        ImportPlan::Update {
            target_ref: target.clone(),
        }
    }
}

/// Destination-aware planning: when the file's source brain IS the
/// destination brain and no live current record exists for the ref,
/// the entity was tombstoned or removed since export — refuse as a
/// conflict naming the ref, never silently resurrect it. A different
/// source brain (or no ref) is a create with provenance.
pub fn plan_import_for(
    parsed: &MarkdownRecord,
    exported_hash: Option<&str>,
    dest_brain: &str,
    current: Option<&MarkdownRecord>,
) -> ImportPlan {
    if current.is_none() {
        if let Some(target) = &parsed.source_ref {
            let source_brain = target.rsplit_once(':').map(|(b, _)| b).unwrap_or("");
            if source_brain == dest_brain {
                return ImportPlan::Conflict {
                    target_ref: target.clone(),
                    detail: "target record is tombstoned or missing in destination brain".into(),
                };
            }
        }
    }
    plan_import(parsed, exported_hash, current)
}

/// Standards parity for import: exactly the check a direct `learn`
/// runs. Pointer-like text in the *body* is inert — only frontmatter
/// `evidence` entries are evidence, and `record` entries must parse as
/// pointers here and re-resolve at the daemon write path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error(transparent)]
    Standards(#[from] Violation),
    #[error("unknown kind {0:?}")]
    UnknownKind(String),
}

pub fn validate_import(parsed: &MarkdownRecord, strict: bool) -> Result<Verdict, ImportError> {
    let kind =
        parse_kind(&parsed.kind).map_err(|_| ImportError::UnknownKind(parsed.kind.clone()))?;
    Ok(standards::check(
        kind,
        &parsed.body,
        &parsed.evidence,
        Policy { strict },
    )?)
}

// ── Optional local extraction (proposals only) ──────────────────────

/// Extraction is off by default. `available=false` models a configured
/// local model that cannot be loaded: a loud refusal, never an empty
/// success. Model + revision are recorded on every candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractionConfig {
    pub enabled: bool,
    pub available: bool,
    pub model: String,
    pub revision: String,
}

impl Default for ExtractionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            available: false,
            model: "local-heuristic".into(),
            revision: "v1".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtractionError {
    #[error("extraction is disabled (off by default); enable it explicitly to propose candidates")]
    Disabled,
    #[error("local extraction model {model}@{revision} is unavailable; refusing rather than returning an empty success")]
    ModelUnavailable { model: String, revision: String },
}

/// A proposed record in `learn` shape. Persisting it requires an
/// explicit `learn` by a human/agent; it is flagged `needs_evidence`
/// until grounded evidence is attached.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Candidate {
    pub title: String,
    pub body: String,
    pub kind: Kind,
    pub topics: Vec<String>,
    pub evidence: Vec<Evidence>,
    pub needs_evidence: bool,
    pub model: String,
    pub revision: String,
}

impl Candidate {
    /// The exact argument object a `learn` call takes for this candidate.
    pub fn to_learn_args(&self) -> serde_json::Value {
        serde_json::json!({
            "title": self.title,
            "kind": serde_json::to_value(self.kind).unwrap_or_default(),
            "body": self.body,
            "topics": self.topics,
            "evidence": serde_json::to_value(&self.evidence).unwrap_or_default(),
        })
    }
}

/// The local extraction seam: a future local-model backend implements
/// this trait behind the same off-by-default config. No backend may
/// persist — implementations only propose.
pub trait Extractor {
    fn extract(
        &self,
        document: &str,
        config: &ExtractionConfig,
    ) -> Result<Vec<Candidate>, ExtractionError>;
}

/// Guarded entry for any backend: the off-by-default and
/// model-availability checks live here AND inside the shipped backend,
/// so no public trait call can bypass them.
pub fn extract_with(
    extractor: &dyn Extractor,
    document: &str,
    config: &ExtractionConfig,
) -> Result<Vec<Candidate>, ExtractionError> {
    if !config.enabled {
        return Err(ExtractionError::Disabled);
    }
    if !config.available {
        return Err(ExtractionError::ModelUnavailable {
            model: config.model.clone(),
            revision: config.revision.clone(),
        });
    }
    extractor.extract(document, config)
}

/// Deterministic local heuristic backend (the shipped default).
pub struct HeuristicExtractor;

impl Extractor for HeuristicExtractor {
    fn extract(
        &self,
        document: &str,
        config: &ExtractionConfig,
    ) -> Result<Vec<Candidate>, ExtractionError> {
        if !config.enabled {
            return Err(ExtractionError::Disabled);
        }
        if !config.available {
            return Err(ExtractionError::ModelUnavailable {
                model: config.model.clone(),
                revision: config.revision.clone(),
            });
        }
        let mut out: Vec<Candidate> = Vec::new();
        let mut heading = String::from("extracted note");
        let mut in_fence = false;
        for line in document.lines() {
            let t = line.trim();
            if t.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            if let Some(h) = t.strip_prefix('#') {
                let h = h.trim_start_matches('#').trim();
                if !h.is_empty() {
                    heading = h.to_string();
                }
            } else if let Some(bullet) = t.strip_prefix("- ") {
                let body = bullet.trim();
                if body.is_empty() {
                    continue;
                }
                let kind = Kind::Fact;
                // Unique descriptive title: heading + first words, so
                // several candidates from one section can each be
                // learned (learn refuses duplicate current titles).
                let words: Vec<&str> = body.split_whitespace().take(5).collect();
                let mut title = format!("{heading}: {}", words.join(" "));
                if out.iter().any(|c: &Candidate| c.title == title) {
                    title = format!("{title} ({})", out.len() + 1);
                }
                out.push(Candidate {
                    title,
                    body: body.to_string(),
                    kind,
                    topics: Vec::new(),
                    evidence: Vec::new(),
                    needs_evidence: !kind.evidence_satisfied(&[]),
                    model: config.model.clone(),
                    revision: config.revision.clone(),
                });
            }
        }
        Ok(out)
    }
}

/// Extract with the shipped heuristic backend. Off by default; an
/// unavailable local model is a loud refusal, never an empty success.
/// No network, no cloud, no persistence — this only proposes.
pub fn extract_candidates(
    document: &str,
    config: &ExtractionConfig,
) -> Result<Vec<Candidate>, ExtractionError> {
    extract_with(&HeuristicExtractor, document, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::EvidenceType;

    fn rec() -> MarkdownRecord {
        MarkdownRecord {
            source_ref: Some("b:01ARZ3NDEKTSV4RRFFQ69G5FAV".into()),
            title: "deploy note".into(),
            kind: "fact".into(),
            topics: vec!["ops/deploy".into()],
            tags: vec!["x".into()],
            evidence: vec![Evidence {
                etype: EvidenceType::Url,
                reference: "https://example.com/spec".into(),
                note: None,
                expect: None,
                interactive_ok: false,
            }],
            body: "the deploy endpoint is beta ordinary production".into(),
            confidence: Some(0.9),
            tier: Some("learned".into()),
            links: vec![("see_also".into(), "b:01ARZ3NDEKTSV4RRFFQ69G5FAV".into())],
            created_at: Some("2026-01-01T00:00:00Z".into()),
            query: None,
        }
    }

    #[test]
    fn view_query_hash_ignores_json_spelling_and_window_compares_instants() {
        // Same view query, two spellings: stored struct order vs
        // follow Value order (both already localized to `porta`).
        let mut stored = rec();
        stored.query = Some("{\"brain\":\"porta\",\"sql\":\"SELECT 1\",\"params\":[1]}".into());
        let mut follow = rec();
        follow.query =
            Some("{ \"params\" : [1], \"sql\" : \"SELECT 1\", \"brain\" : \"porta\" }".into());
        assert_eq!(stored.content_hash(), follow.content_hash());
        // A real SQL edit changes the hash.
        follow.query = Some("{\"brain\":\"porta\",\"sql\":\"SELECT 2\",\"params\":[1]}".into());
        assert_ne!(stored.content_hash(), follow.content_hash());
        // Window: fractional stored timestamp is after a whole-second
        // `since`, and an offset `since` compares as an instant.
        let mut r = rec();
        r.created_at = Some("2026-12-11T10:00:00.500000Z".into());
        assert_eq!(
            filter_subset_window(std::slice::from_ref(&r), None, Some("2026-12-11T10:00:00Z"))
                .len(),
            1
        );
        assert_eq!(
            filter_subset_window(
                std::slice::from_ref(&r),
                None,
                Some("2026-12-11T06:00:00-05:00")
            )
            .len(),
            0
        );
    }

    #[test]
    fn round_trip_preserves_fields_and_hash_is_stable() {
        let r = rec();
        let md = export_markdown(&r);
        let (p, hash) = parse_markdown(&md).unwrap();
        assert_eq!(p, r);
        assert_eq!(hash.as_deref(), Some(r.content_hash().as_str()));
        assert_eq!(export_markdown(&p), md);
        // Subset filter by topic.
        assert_eq!(
            filter_subset(std::slice::from_ref(&r), Some("ops/")).len(),
            1
        );
        assert_eq!(filter_subset(&[r], Some("other/")).len(), 0);
    }

    #[test]
    fn edit_updates_exactly_and_stale_export_conflicts() {
        let r = rec();
        let md = export_markdown(&r);
        let (mut edited, hash) = parse_markdown(&md).unwrap();
        assert_eq!(
            plan_import(&edited, hash.as_deref(), Some(&r)),
            ImportPlan::Unchanged {
                target_ref: r.source_ref.clone().unwrap()
            }
        );
        edited.body = "the deploy endpoint is gamma revised production".into();
        assert!(matches!(
            plan_import(&edited, hash.as_deref(), Some(&r)),
            ImportPlan::Update { .. }
        ));
        // Source moved on after export: the *original* file now conflicts.
        let (orig, hash2) = parse_markdown(&md).unwrap();
        let mut current = r.clone();
        current.body = edited.body.clone();
        match plan_import(&orig, hash2.as_deref(), Some(&current)) {
            ImportPlan::Conflict { target_ref, .. } => {
                assert_eq!(target_ref, "b:01ARZ3NDEKTSV4RRFFQ69G5FAV")
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        // No source ref → create; named ref with no current target in
        // the destination (fresh/cross-brain import) → create.
        let mut new = rec();
        new.source_ref = None;
        assert_eq!(plan_import(&new, None, None), ImportPlan::Create);
        assert_eq!(plan_import(&rec(), None, None), ImportPlan::Create);
    }

    #[test]
    fn malformed_markdown_refuses_loudly() {
        assert_eq!(
            parse_markdown("no frontmatter").unwrap_err(),
            MarkdownError::NoFrontmatter
        );
        assert!(matches!(
            parse_markdown("---\ntitle: \"x\"\n").unwrap_err(),
            MarkdownError::UnclosedFrontmatter
        ));
        assert!(matches!(
            parse_markdown("---\nkind: \"fact\"\n---\nbody").unwrap_err(),
            MarkdownError::MissingField("title")
        ));
        assert!(matches!(
            parse_markdown("---\ntitle: \"x\"\nkind: \"bogus\"\n---\nbody").unwrap_err(),
            MarkdownError::UnknownKind(_)
        ));
        assert!(parse_markdown("").unwrap_err() == MarkdownError::NoFrontmatter);
    }

    #[test]
    fn standards_parity_and_pointer_text_cannot_forge_citations() {
        // Pointer-like body text is inert: no evidence is minted from it.
        let mut forged = rec();
        forged.evidence = Vec::new();
        forged.body = "see b:01ARZ3NDEKTSV4RRFFQ69G5FAV for proof".into();
        let md = export_markdown(&forged);
        let (p, _) = parse_markdown(&md).unwrap();
        assert!(p.evidence.is_empty());
        let v = validate_import(&p, false).unwrap();
        assert!(v.needs_evidence && v.record_pointers.is_empty());
        assert!(validate_import(&p, true).is_err());
        // A real record-evidence entry must parse as a pointer.
        let mut bad = rec();
        bad.evidence = vec![Evidence {
            etype: EvidenceType::Record,
            reference: "not a pointer".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }];
        assert!(validate_import(&bad, false).is_err());
        let grounded = rec();
        assert!(!validate_import(&grounded, true).unwrap().needs_evidence);
    }

    #[test]
    fn extraction_is_off_by_default_unavailable_is_loud_and_proposes_only() {
        let doc =
            "# Ops\n- alpha widget ships on tuesdays\n- beta widget uses copper meadow cache\n";
        assert_eq!(
            extract_candidates(doc, &ExtractionConfig::default()).unwrap_err(),
            ExtractionError::Disabled
        );
        let mut cfg = ExtractionConfig {
            enabled: true,
            ..Default::default()
        };
        assert!(matches!(
            extract_candidates(doc, &cfg).unwrap_err(),
            ExtractionError::ModelUnavailable { .. }
        ));
        cfg.available = true;
        let cs = extract_candidates(doc, &cfg).unwrap();
        assert_eq!(cs.len(), 2);
        assert!(cs.iter().all(|c| c.needs_evidence && c.evidence.is_empty()));
        assert!(cs
            .iter()
            .all(|c| c.model == "local-heuristic" && c.revision == "v1"));
        assert!(cs.iter().any(|c| c.body.contains("copper meadow")));
        assert!(extract_candidates("", &cfg).unwrap().is_empty());
        assert!(extract_candidates("# H\nno bullets", &cfg)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn whitespace_segment_unknown_kind_and_missing_hash_are_strict() {
        // Leading indentation survives a round-trip (trim_end only).
        let mut r = rec();
        r.body = "\n  indented code block\nsecond line".into();
        let (p, _) = parse_markdown(&export_markdown(&r)).unwrap();
        assert_eq!(p.body, r.body.trim_end());
        // Segment-aware subset: ops does not match ops-legacy or opsin.
        let mut other = rec();
        other.topics = vec!["ops-legacy/deploy".into()];
        assert_eq!(
            filter_subset(std::slice::from_ref(&other), Some("ops")).len(),
            0
        );
        assert_eq!(
            filter_subset_window(std::slice::from_ref(&r), None, Some("2026-06-01T00:00:00Z"))
                .len(),
            0
        );
        // Unknown kind refuses in validate_import, never coerced to fact.
        let mut bogus = rec();
        bogus.kind = "bogus".into();
        assert!(matches!(
            validate_import(&bogus, false).unwrap_err(),
            ImportError::UnknownKind(_)
        ));
        // Missing export hash against an existing target conflicts.
        assert!(matches!(
            plan_import(&rec(), None, Some(&rec())),
            ImportPlan::Conflict { .. }
        ));
        // Unknown / duplicate frontmatter keys refuse.
        assert!(parse_markdown("---\ntitle: \"x\"\nkind: \"fact\"\nzzz: 1\n---\nb").is_err());
        assert!(parse_markdown("---\ntitle: \"x\"\ntitle: \"y\"\nkind: \"fact\"\n---\nb").is_err());
        // Unquoted scalars parse (corpus convention).
        let (u, _) = parse_markdown("---\ntitle: plain title\nkind: fact\n---\nbody").unwrap();
        assert_eq!(u.title, "plain title");
    }

    #[test]
    fn extraction_titles_unique_fences_skipped_and_learn_args_shape() {
        let doc = "# Ops\n- alpha widget ships\n- alpha widget ships again\n```\n- not a fact\n```\n#\n- beta widget works\n";
        let cfg = ExtractionConfig {
            enabled: true,
            available: true,
            ..Default::default()
        };
        let cs = extract_candidates(doc, &cfg).unwrap();
        assert_eq!(cs.len(), 3, "{cs:?}");
        let titles: std::collections::HashSet<&str> = cs.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles.len(), 3);
        assert!(cs.iter().all(|c| !c.body.contains("not a fact")));
        let args = cs[0].to_learn_args();
        assert_eq!(args["kind"], "fact");
        assert!(args["title"].is_string() && args["body"].is_string());
        // The public trait surface cannot bypass the guards.
        assert!(matches!(
            HeuristicExtractor.extract(doc, &ExtractionConfig::default()),
            Err(ExtractionError::Disabled)
        ));
        assert!(matches!(
            extract_with(&HeuristicExtractor, doc, &ExtractionConfig::default()),
            Err(ExtractionError::Disabled)
        ));
        // Same-brain missing target conflicts; cross-brain creates.
        let mut same = rec();
        same.source_ref = Some("porta:01ARZ3NDEKTSV4RRFFQ69G5FAV".into());
        assert!(matches!(
            plan_import_for(&same, Some("sha256:x"), "porta", None),
            ImportPlan::Conflict { .. }
        ));
        assert_eq!(
            plan_import_for(&same, Some("sha256:x"), "portb", None),
            ImportPlan::Create
        );
        // Non-finite confidence refuses at parse.
        assert!(
            parse_markdown("---\ntitle: \"x\"\nkind: \"fact\"\nconfidence: NaN\n---\nb").is_err()
        );
        // Candidates survive a JSON round-trip (Serialize/Deserialize).
        let back: Vec<Candidate> =
            serde_json::from_str(&serde_json::to_string(&cs).unwrap()).unwrap();
        assert_eq!(back, cs);
    }
}
