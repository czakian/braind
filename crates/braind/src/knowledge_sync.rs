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
//! removes only record files superseded by a local tombstone or a
//! transcript-exclusion. Tombstones are monotonic (never pruned)
//! and peer-owned files are never deleted.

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

/// Remove `*.json` in `dir` only when its stem is in `removable`
/// (a local tombstone or a transcript-exclusion superseding it) AND
/// its content parses as JSON naming `brain`. A file merely absent
/// from this host's live set may be peer-owned (exported by another
/// host, not yet imported here) — never deleted on absence alone.
fn prune(
    dir: &Path,
    removable: &std::collections::BTreeSet<String>,
    brain: &str,
) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) == Some("json") {
            if let Some(stem) = p.file_stem().and_then(|x| x.to_str()) {
                if removable.contains(stem) {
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

/// Refuse to write into a non-empty brain output that this writer
/// does not own: no `manifest.json` means it was not produced by a
/// prior export (matching the v0 export ownership guard).
fn check_out_owned(out: &Path, brain: &str) -> Result<(), String> {
    if !out.exists() {
        return Ok(());
    }
    let mut entries = match std::fs::read_dir(out) {
        Ok(rd) => rd,
        Err(e) => return Err(format!("{}: {e}", out.display())),
    };
    if entries.next().is_none() {
        return Ok(());
    }
    if out.join("manifest.json").exists() {
        return Ok(());
    }
    Err(format!(
        "{brain}: refusing to export into non-empty {} without manifest.json — not a knowledge-sync output",
        out.display()
    ))
}

pub fn brain_out(knowledge_root: &Path, name: &BrainName) -> PathBuf {
    knowledge_root.join("brains").join(name.rel_path())
}

/// Every directory below `dir` that holds `marker` and whose path is a
/// brain name. Brains nest (`a` and `a/b`), so a match is descended into
/// too, as in the catalog walk; a partition's Lance directories are its
/// storage and are not entered. Directories no brain name can address are
/// collected in `unaddressable`, their contents unvisited.
fn walk_brains(
    dir: &Path,
    name: Option<&BrainName>,
    marker: &str,
    found: &mut Vec<BrainName>,
    unaddressable: &mut Vec<String>,
) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", dir.display());
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(at(e)),
    };
    let mut entries = entries.collect::<std::io::Result<Vec<_>>>().map_err(at)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let segment = entry.file_name().to_string_lossy().to_string();
        let storage = [
            brain_store::partition::LANCE_DIR,
            crate::reembed::REEMBED_OLD,
            crate::reembed::REEMBED_NEW,
        ];
        if !path.is_dir() || storage.contains(&segment.as_str()) {
            continue;
        }
        let child = match name {
            None => BrainName::parse(&segment),
            Some(n) => n.join(&segment),
        };
        let Ok(child) = child else {
            unaddressable.push(match name {
                Some(n) => format!("{n}/{segment}"),
                None => segment,
            });
            continue;
        };
        if path.join(marker).is_file() {
            found.push(child.clone());
        }
        walk_brains(&path, Some(&child), marker, found, unaddressable)?;
    }
    Ok(())
}

/// Discover brains under a home by their `state.sqlite` partitions, in
/// name order, with the directories under `brains/` that no brain name can
/// address.
pub fn discover_brains(home: &BraindHome) -> Result<(Vec<BrainName>, Vec<String>), String> {
    let (mut brains, mut unaddressable) = (Vec::new(), Vec::new());
    walk_brains(
        &home.brains_dir(),
        None,
        brain_store::partition::STATE_DB,
        &mut brains,
        &mut unaddressable,
    )?;
    brains.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok((brains, unaddressable))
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
    // Read-only manifest read: never WAL/migrate the daemon's DB.
    let manifest = Partition::manifest_readonly(&dir).map_err(|e| format!("{name}: {e}"))?;
    let rows =
        brain_store::knowledge::scan_all_records(&dir.join(brain_store::partition::LANCE_DIR))
            .await
            .map_err(|e| format!("{name}: reading records: {e}"))?;
    let brain = name.to_string();
    let mut live = Vec::new();
    let mut dead = Vec::new();
    let mut excluded = 0usize;
    let mut excluded_ids: std::collections::BTreeSet<String> = Default::default();
    for row in latest(rows) {
        if is_transcript_derived(&row) {
            excluded += 1;
            excluded_ids.insert(row.entity_id.clone());
        } else if row.tombstone {
            dead.push(row);
        } else {
            live.push(row);
        }
    }
    live.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    dead.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));

    let out = brain_out(knowledge_root, name);
    check_out_owned(&out, &brain)?;
    let records_dir = out.join("records");
    let tombs_dir = out.join("tombstones");
    let md_dir = out.join("markdown");
    // A peer tombstone in `out` must never be resurrected by writing
    // a live record over it (tombstones are monotonic, no import yet).
    for r in &live {
        if tombs_dir.join(format!("{}.json", r.entity_id)).exists() {
            return Err(format!(
                "{brain}: refusing to export live record {} — a tombstone for it already exists in {}; deletions are monotonic",
                r.entity_id,
                tombs_dir.display()
            ));
        }
    }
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
    // Only superseded records are removable; tombstones never pruned.
    let removable: std::collections::BTreeSet<String> =
        dead_ids.union(&excluded_ids).cloned().collect();
    prune(&records_dir, &removable, &brain)?;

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
        // Slugs are lossy (`ops/cache`, `ops-cache`): a topic whose slug
        // an earlier one holds takes a numbered file of its own.
        let base = slug(topic);
        let mut file = format!("{base}.md");
        let mut n = 1;
        while !md_keep.insert(file.clone()) {
            n += 1;
            file = format!("{base}-{n}.md");
        }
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
    // Files this writer owns in markdown/ are exactly those the
    // PRIOR INDEX linked to; capture them before overwriting it.
    // Peer/hand-written .md files are never pruned.
    let prior_owned: std::collections::BTreeSet<String> =
        std::fs::read_to_string(md_dir.join("INDEX.md"))
            .ok()
            .map(|t| {
                t.split("](")
                    .filter_map(|s| s.split(')').next())
                    .filter(|s| s.ends_with(".md"))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
    write(&md_dir.join("INDEX.md"), &index, &mut files)?;
    if md_dir.exists() {
        for e in std::fs::read_dir(&md_dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.ends_with(".md")
                && fname != "INDEX.md"
                && prior_owned.contains(&fname)
                && !md_keep.contains(&fname)
            {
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

/// A bare export's reports, plus what the run left out.
#[derive(Debug)]
pub struct ExportAll {
    pub reports: Vec<ExportReport>,
    /// One line per directory or tracked manifest that was not exported
    /// and should not pass unnoticed.
    pub warnings: Vec<String>,
}

pub async fn export_all_at(home: &BraindHome, knowledge_root: &Path) -> Result<ExportAll, String> {
    // Bare export refreshes only brains already tracked in the
    // knowledge checkout; `add <name>` is how a new brain is tracked.
    let (brains, unaddressable) = discover_brains(home)?;
    let (mut tracked, mut stray) = (Vec::new(), Vec::new());
    walk_brains(
        &knowledge_root.join("brains"),
        None,
        "manifest.json",
        &mut tracked,
        &mut stray,
    )?;
    let mut warnings = Vec::new();
    for (root, dirs) in [(home.root(), unaddressable), (knowledge_root, stray)] {
        for dir in dirs {
            warnings.push(format!(
                "skipping brains/{dir} under {}: not an addressable brain name",
                root.display()
            ));
        }
    }
    for name in tracked.iter().filter(|n| !brains.contains(n)) {
        warnings.push(format!(
            "brains/{name} is tracked in {} but this home has no such brain; not refreshed",
            knowledge_root.display()
        ));
    }
    let mut reports = Vec::new();
    for name in brains.iter().filter(|n| tracked.contains(n)) {
        reports.push(export_brain_at(home, name, knowledge_root).await?);
    }
    Ok(ExportAll { reports, warnings })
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
