//! `knowledge-sync` (braind-knowledge sanctioned writer): exports
//! daemon brains to the checked-in `braind-knowledge` layout.
//!
//! Binary choice: README invokes `knowledge-sync export` and
//! `knowledge-sync add <name>`, so this is a sibling `[[bin]]` in
//! `crates/braind` (reusing the lib, `BraindHome`, and the M11
//! standalone partition read) rather than a `braind` subcommand
//! whose name would not match the documented invocation. A new
//! crate would duplicate that wiring for one exporter.
//!
//! Layout (per braind-knowledge README):
//! `brains/<name>/manifest.json`, `records/<ulid>.json` (one pretty
//! record per file), `tombstones/<ulid>.json`, `markdown/` audit
//! view. Audience is always `repo`: transcript-derived records are
//! excluded at this boundary (§11.2). Output is deterministic
//! (sorted entities/topics/tags, sorted JSON keys, pretty-printed)
//! and idempotent: a second export writes byte-identical files and
//! removes only stale files superseded by a tombstone/change.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use brain_core::BrainName;
use brain_store::{BraindHome, Partition, RecordRow};
use serde::Serialize;
use serde_json::{json, Value};

pub const SCHEMA: &str = "knowledge-sync/1";
pub const AUDIENCE: &str = "repo";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportReport {
    pub brain: String,
    pub records: usize,
    pub tombstones: usize,
    pub excluded_transcript: usize,
    pub out: String,
    pub files: Vec<String>,
}

pub fn is_transcript_derived(row: &RecordRow) -> bool {
    // Fail closed: malformed or non-array evidence cannot prove the
    // record is repo-safe, so it is excluded from the repo audience.
    let Ok(v) = serde_json::from_str::<Value>(&row.evidence) else {
        return true;
    };
    let Some(arr) = v.as_array() else { return true };
    arr.iter()
        .any(|e| e.get("type").and_then(Value::as_str) == Some("transcript"))
}

fn latest(rows: Vec<RecordRow>) -> Vec<RecordRow> {
    let mut map: BTreeMap<String, RecordRow> = BTreeMap::new();
    for r in rows {
        match map.get(&r.entity_id) {
            Some(e) if e.rev >= r.rev => {}
            _ => {
                map.insert(r.entity_id.clone(), r);
            }
        }
    }
    map.into_values().collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

fn parsed(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| json!(s))
}

pub fn record_json(row: &RecordRow, brain: &str) -> Value {
    json!({
        "brain": brain,
        "id": row.entity_id,
        "version_id": row.version_id,
        "rev": row.rev,
        "created_at": row.created_at,
        "kind": row.kind,
        "tier": row.tier,
        "title": row.title,
        "body": row.body,
        "topics": sorted(row.topics.clone()),
        "tags": sorted(row.tags.clone()),
        "confidence": row.confidence,
        "needs_evidence": row.needs_evidence,
        "evidence": parsed(&row.evidence),
        "links": row.links.iter().map(|(rel, to)| json!({"rel": rel, "to": to})).collect::<Vec<_>>(),
        "query": row.query.as_deref().map(parsed),
        "origin": parsed(&row.origin),
        "tombstone": row.tombstone,
    })
}

pub fn tombstone_json(row: &RecordRow, brain: &str) -> Value {
    json!({
        "brain": brain,
        "id": row.entity_id,
        "version_id": row.version_id,
        "rev": row.rev,
        "created_at": row.created_at,
        "kind": row.kind,
        "title": row.title,
        "reason": row.reason,
        "tombstone": true,
    })
}

fn slug(s: &str) -> String {
    let t: String = s
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let t = t.trim_matches('-');
    if t.is_empty() {
        "untopiced".into()
    } else {
        t.chars().take(64).collect()
    }
}

fn pretty(v: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(v).unwrap())
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Remove `*.json` in `dir` whose stem is not in `keep`, but only
/// files this writer owns: content parses as JSON naming `brain`.
/// Hand-written or foreign files are never deleted.
fn prune(dir: &Path, keep: &std::collections::BTreeSet<String>, brain: &str) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) == Some("json") {
            if let Some(stem) = p.file_stem().and_then(|x| x.to_str()) {
                if !keep.contains(stem) {
                    let owned = std::fs::read_to_string(&p)
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .is_some_and(|v| v.get("brain").and_then(Value::as_str) == Some(brain));
                    if owned {
                        std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn brain_out(knowledge_root: &Path, name: &BrainName) -> PathBuf {
    knowledge_root.join("brains").join(name.rel_path())
}

/// Discover brains under a home by their `state.sqlite` partitions.
pub fn discover_brains(home: &BraindHome) -> Result<Vec<BrainName>, String> {
    let root = home.brains_dir();
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<BrainName>) -> Result<(), String> {
        if !dir.exists() {
            return Ok(());
        }
        if dir.join("state.sqlite").exists() {
            if let Ok(rel) = dir.strip_prefix(base) {
                let name = rel.to_string_lossy().replace('\\', "/");
                if let Ok(n) = BrainName::parse(&name) {
                    out.push(n);
                }
            }
            return Ok(());
        }
        for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            if e.file_type().map_err(|e| e.to_string())?.is_dir() {
                walk(base, &e.path(), out)?;
            }
        }
        Ok(())
    }
    walk(&root, &root, &mut out)?;
    out.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(out)
}

/// Standalone export (M11 `export_at` precedent): direct partition
/// read, no daemon, no models; mid-reembed brains refused.
pub async fn export_brain_at(
    home: &BraindHome,
    name: &BrainName,
    knowledge_root: &Path,
) -> Result<ExportReport, String> {
    let dir = home.brain_dir(name);
    if dir.join(crate::reembed::REEMBED_OLD).exists() {
        return Err(format!(
            "{name}: interrupted reembed — finish `braind reembed {name}` first"
        ));
    }
    if !dir.exists() {
        return Err(format!("no brain {name:?} under {}", home.root().display()));
    }
    let partition = Partition::open(&dir).map_err(|e| format!("{name}: {e}"))?;
    let manifest = partition.manifest().map_err(|e| format!("{name}: {e}"))?;
    let rows = brain_store::knowledge::scan_all_records(&partition.lance_dir())
        .await
        .map_err(|e| format!("{name}: reading records: {e}"))?;
    let brain = name.to_string();
    let mut live = Vec::new();
    let mut dead = Vec::new();
    let mut excluded = 0usize;
    for row in latest(rows) {
        if is_transcript_derived(&row) {
            excluded += 1;
        } else if row.tombstone {
            dead.push(row);
        } else {
            live.push(row);
        }
    }
    live.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    dead.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));

    let out = brain_out(knowledge_root, name);
    let records_dir = out.join("records");
    let tombs_dir = out.join("tombstones");
    let md_dir = out.join("markdown");
    for d in [&out, &records_dir, &tombs_dir, &md_dir] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }

    let manifest_v = json!({
        "audience": AUDIENCE,
        "brain": brain,
        "description": manifest.description,
        "record_count": live.len(),
        "schema": SCHEMA,
        "scope": brain,
        "tombstone_count": dead.len(),
    });
    let mut files = Vec::new();
    let write = |path: &Path, text: &str, files: &mut Vec<String>| -> Result<(), String> {
        write_if_changed(path, text)?;
        files.push(
            path.strip_prefix(knowledge_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/"),
        );
        Ok(())
    };
    write(&out.join("manifest.json"), &pretty(&manifest_v), &mut files)?;

    let live_ids: std::collections::BTreeSet<String> =
        live.iter().map(|r| r.entity_id.clone()).collect();
    let dead_ids: std::collections::BTreeSet<String> =
        dead.iter().map(|r| r.entity_id.clone()).collect();
    for r in &live {
        write(
            &records_dir.join(format!("{}.json", r.entity_id)),
            &pretty(&record_json(r, &brain)),
            &mut files,
        )?;
    }
    for r in &dead {
        write(
            &tombs_dir.join(format!("{}.json", r.entity_id)),
            &pretty(&tombstone_json(r, &brain)),
            &mut files,
        )?;
    }
    prune(&records_dir, &live_ids, &brain)?;
    prune(&tombs_dir, &dead_ids, &brain)?;

    // Markdown audit view: INDEX + one file per primary topic.
    let mut by_topic: BTreeMap<String, Vec<&RecordRow>> = BTreeMap::new();
    for r in &live {
        by_topic
            .entry(
                r.topics
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "untopiced".into()),
            )
            .or_default()
            .push(r);
    }
    let mut index = format!(
        "# {brain}\n\n- records: {}\n- tombstones: {}\n- excluded_transcript: {}\n\n",
        live.len(),
        dead.len(),
        excluded
    );
    let mut md_keep = std::collections::BTreeSet::new();
    for (topic, rs) in &by_topic {
        let file = format!("{}.md", slug(topic));
        md_keep.insert(file.clone());
        index.push_str(&format!("- [{topic}]({file}) — {}\n", rs.len()));
        let mut text = format!("# {topic}\n");
        let mut sorted_rs = rs.clone();
        sorted_rs.sort_by(|a, b| a.title.cmp(&b.title).then(a.entity_id.cmp(&b.entity_id)));
        for r in sorted_rs {
            text.push_str(&format!(
                "\n## {}\n\n- id: {}\n- kind: {}\n- confidence: {}\n\n{}\n",
                r.title, r.entity_id, r.kind, r.confidence, r.body
            ));
        }
        write(&md_dir.join(&file), &text, &mut files)?;
    }
    if !dead.is_empty() {
        index.push_str("\n## Tombstones\n");
        for r in &dead {
            index.push_str(&format!("- {} — {}\n", r.entity_id, r.title));
        }
    }
    write(&md_dir.join("INDEX.md"), &index, &mut files)?;
    // Prune stale topic files.
    if md_dir.exists() {
        for e in std::fs::read_dir(&md_dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.ends_with(".md") && fname != "INDEX.md" && !md_keep.contains(&fname) {
                std::fs::remove_file(e.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    files.sort();
    Ok(ExportReport {
        brain,
        records: live.len(),
        tombstones: dead.len(),
        excluded_transcript: excluded,
        out: out.to_string_lossy().to_string(),
        files,
    })
}

pub async fn export_all_at(
    home: &BraindHome,
    knowledge_root: &Path,
) -> Result<Vec<ExportReport>, String> {
    // Bare export refreshes only brains already tracked in the
    // knowledge checkout; `add <name>` is how a new brain is tracked.
    let mut out = Vec::new();
    for name in discover_brains(home)? {
        if brain_out(knowledge_root, &name)
            .join("manifest.json")
            .exists()
        {
            out.push(export_brain_at(home, &name, knowledge_root).await?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(id: &str, tomb: bool, ev: &str) -> RecordRow {
        RecordRow {
            entity_id: id.into(),
            version_id: "v1".into(),
            rev: 1,
            created_at: "2026-01-01T00:00:00Z".into(),
            kind: "fact".into(),
            tier: "learned".into(),
            title: "t".into(),
            body: "b".into(),
            topics: vec!["z".into(), "a".into()],
            tags: vec![],
            confidence: 0.9,
            needs_evidence: false,
            evidence: ev.into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: tomb,
            reason: None,
            query: None,
        }
    }
    #[test]
    fn transcript_detection_and_determinism() {
        let t = row(
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            false,
            r#"[{"type":"transcript","ref":"s"}]"#,
        );
        assert!(is_transcript_derived(&t));
        let f = row(
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            false,
            r#"[{"type":"file","ref":"a@b"}]"#,
        );
        assert!(!is_transcript_derived(&f));
        assert_eq!(pretty(&record_json(&f, "b")), pretty(&record_json(&f, "b")));
        assert!(pretty(&record_json(&f, "b")).contains("\"topics\": [\n    \"a\",\n    \"z\"\n  ]"));
    }
}
