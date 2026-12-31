//! `braind migrate` (DESIGN-v1 §11 P6, §12): import v0 brains into v1
//! partitions. Read-only on the v0 home — it is parsed, never written.
//!
//! The mapping (§12, "v0 migration mapping"):
//! - each v0 supersede chain collapses into ONE v1 entity: its versions in
//!   chain order (`rev` 1..n), the newest current; only the current
//!   version is embedded (the earlier ones are history);
//! - the head's v0 id survives as the `entity_id`; every other member's
//!   id goes to the partition's `aliases`, so external `brain:ulid` refs
//!   keep resolving;
//! - links are rewritten through the chain table to canonical pointers;
//! - tombstones carry (a tombstoned head publishes as a tombstone);
//! - `plan--<x>` becomes `plan/<x>`; other names carry unchanged unless
//!   renamed; every partition is stamped with this host's origin.
//!
//! Legacy data predates the data standards (§8.4): v0 bodies over the
//! cap and file evidence without a content hash are carried as they are,
//! tagged `v0-oversize` / `v0-unhashed` so a later `/relearn` pass can
//! find them — the standards govern v1 writes, not history.
//!
//! The snapshot (`store/records.jsonl`) is cross-checked against a replay
//! of the journal (the v0 WAL): a brain whose snapshot is missing or lags
//! its journal is refused, never left behind or half-imported.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use brain_core::record::{EvidenceType, Kind, Record};
use brain_core::standards::{BODY_CAP_TOKENS, MIN_HASH_HEX};
use brain_core::{chunk::TokenCounter, BrainName, Pointer};
use brain_store::partition::{LANCE_DIR, STATE_DB};
use brain_store::{Knowledge, Manifest, Partition, RecordRow};
use serde::Serialize;
use serde_json::{json, Value};

use crate::state::AppState;
use crate::tools::{build_chunk_rows, embed_chunks};

/// Brains pinned on import unless told otherwise: v0's toolbox and
/// personas held the always-in-scope corpus (§4).
pub const DEFAULT_PINNED: &[&str] = &["toolbox", "personas"];
pub const TAG_OVERSIZE: &str = "v0-oversize";
/// Where brains are built before they move into `brains/`.
pub const STAGING: &str = ".migrate-staging";
pub const TAG_UNHASHED: &str = "v0-unhashed";

#[derive(Debug, Clone, Default)]
pub struct MigrateOptions {
    /// The v0 home (the directory holding `brains/`).
    pub from: PathBuf,
    /// v0 brain names to import; empty = every brain.
    pub only: Vec<String>,
    /// `v0 name → v1 name` overrides of the default mapping.
    pub renames: Vec<(String, String)>,
    /// v1 names to pin; `None` = [`DEFAULT_PINNED`].
    pub pin: Option<Vec<String>>,
    /// Plan and report; write nothing.
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BrainReport {
    pub v0: String,
    pub v1: String,
    pub description: String,
    pub pinned: bool,
    /// v0 records read.
    pub records: usize,
    /// v1 entities (one per supersede chain).
    pub entities: usize,
    /// Versions published (chain members, plus a tombstone per retired head).
    pub versions: usize,
    pub tombstoned: usize,
    pub aliases: usize,
    pub links: usize,
    /// Links whose target is not among the imported records (kept, pointing
    /// at the mapped brain).
    pub links_unresolved: usize,
    pub oversize: usize,
    pub unhashed: usize,
}

/// One v0 brain, parsed.
struct V0Brain {
    name: String,
    v1: BrainName,
    scope: String,
    parent: Option<String>,
    topics: Vec<String>,
    records: BTreeMap<String, Record>,
}

/// The default v1 name of a v0 brain: `plan--x` → `plan/x`.
pub fn default_name(v0: &str) -> String {
    match v0.strip_prefix("plan--") {
        Some(rest) => format!("plan/{rest}"),
        None => v0.to_string(),
    }
}

/// The files a v0 brain owns: a directory holding any of them is a brain.
/// One that has lost its snapshot still counts, so that it is refused by
/// name rather than left behind.
const V0_BRAIN_MARKERS: &[&str] = &[SNAPSHOT, "journal", "brain.toml"];
const SNAPSHOT: &str = "store/records.jsonl";

fn is_v0_brain(dir: &Path) -> Result<bool, String> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    match std::fs::metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(at(dir, e)),
    }
    for marker in V0_BRAIN_MARKERS {
        let path = dir.join(marker);
        if path.try_exists().map_err(|e| at(&path, e))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_snapshot(dir: &Path) -> Result<BTreeMap<String, Value>, String> {
    let path = dir.join(SNAPSHOT);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(line).map_err(|e| format!("{}:{}: {e}", path.display(), i + 1))?;
        let id = v["id"]
            .as_str()
            .ok_or_else(|| format!("{}:{}: record without an id", path.display(), i + 1))?
            .to_string();
        out.insert(id, v);
    }
    Ok(out)
}

/// Replay the v0 journal (monthly JSONL segments, in name order) into the
/// logical state it guarantees: the last state of every record, purged
/// ones absent. `None` when the brain has no journal.
fn replay_journal(dir: &Path) -> Result<Option<BTreeMap<String, Value>>, String> {
    let jdir = dir.join("journal");
    let at = |e: std::io::Error| format!("{}: {e}", jdir.display());
    let entries = match std::fs::read_dir(&jdir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(at(e)),
    };
    let mut segments = Vec::new();
    for entry in entries {
        let path = entry.map_err(at)?.path();
        if path.extension().is_some_and(|x| x == "jsonl") {
            segments.push(path);
        }
    }
    segments.sort();
    let mut state = BTreeMap::new();
    for seg in segments {
        let text = std::fs::read_to_string(&seg).map_err(|e| format!("{}: {e}", seg.display()))?;
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let e: Value = serde_json::from_str(line)
                .map_err(|e| format!("{}:{}: {e}", seg.display(), i + 1))?;
            let id = e["record"]["id"].as_str().unwrap_or_default().to_string();
            if e["op"] == "purge" {
                state.remove(&id);
            } else {
                state.insert(id, e["record"].clone());
            }
        }
    }
    Ok(Some(state))
}

fn read_brain(dir: &Path, renames: &HashMap<String, String>) -> Result<V0Brain, String> {
    let fallback = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    let toml: Option<toml::Value> = std::fs::read_to_string(dir.join("brain.toml"))
        .ok()
        .and_then(|t| toml::from_str(&t).ok());
    let field = |k: &str| {
        toml.as_ref()
            .and_then(|t| t.get(k))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let name = field("name").unwrap_or(fallback);
    let target = renames
        .get(&name)
        .cloned()
        .unwrap_or_else(|| default_name(&name));
    let v1 = BrainName::parse(&target).map_err(|e| {
        format!("v0 brain {name:?} maps to {target:?}, not a v1 name ({e}): pass --rename {name}=<name>")
    })?;
    let parse = |values: BTreeMap<String, Value>| -> Result<BTreeMap<String, Record>, String> {
        values
            .into_iter()
            .map(|(id, v)| {
                serde_json::from_value::<Record>(v)
                    .map(|r| (id.clone(), r))
                    .map_err(|e| format!("v0 brain {name:?}: record {id}: {e}"))
            })
            .collect()
    };
    let snapshot = dir.join(SNAPSHOT);
    if !snapshot
        .try_exists()
        .map_err(|e| format!("{}: {e}", snapshot.display()))?
    {
        return Err(format!(
            "v0 brain {name:?}: {SNAPSHOT} is missing — restore the snapshot and retry, \
             or select the other brains with --only"
        ));
    }
    let records = parse(read_snapshot(dir)?)?;
    // Compared as records, not as JSON text: the same f32 confidence is
    // spelled differently by different serializers.
    if let Some(replayed) = replay_journal(dir)? {
        let replayed = parse(replayed)?;
        if replayed != records {
            let differ = records
                .keys()
                .chain(replayed.keys())
                .collect::<HashSet<_>>()
                .into_iter()
                .filter(|k| records.get(*k) != replayed.get(*k))
                .count();
            return Err(format!(
                "v0 brain {name:?}: the snapshot disagrees with its journal on {differ} records \
                 (the snapshot lags the WAL) — start the v0 daemon once so it repairs, then retry"
            ));
        }
    }
    let topics = std::fs::read_to_string(dir.join("manifest.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|m| m["top_topics"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|t| t[0].as_str().map(str::to_string))
        .take(8)
        .collect();
    Ok(V0Brain {
        name,
        v1,
        scope: field("scope").unwrap_or_else(|| "global".into()),
        parent: field("parent"),
        topics,
        records,
    })
}

/// Supersede chains, oldest member first, by head id. Every record lands
/// in exactly one chain; a cycle or a record claimed by two successors is
/// refused.
fn chains(b: &V0Brain) -> Result<Vec<Vec<String>>, String> {
    let ids: HashSet<&str> = b.records.keys().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (id, r) in &b.records {
        // A head is a record nothing in this brain supersedes.
        let superseded = r
            .superseded_by
            .map(|s| s.to_string())
            .filter(|s| ids.contains(s.as_str()));
        if superseded.is_some() {
            continue;
        }
        let mut chain = vec![id.clone()];
        let mut cur = r;
        while let Some(prev) = cur.supersedes.map(|p| p.to_string()) {
            let Some(prev_rec) = b.records.get(&prev) else {
                break;
            };
            if chain.contains(&prev) {
                return Err(format!("v0 brain {:?}: supersede cycle at {prev}", b.name));
            }
            chain.push(prev);
            cur = prev_rec;
        }
        chain.reverse();
        for m in &chain {
            if !seen.insert(m.clone()) {
                return Err(format!(
                    "v0 brain {:?}: record {m} sits in two supersede chains",
                    b.name
                ));
            }
        }
        out.push(chain);
    }
    if seen.len() != b.records.len() {
        return Err(format!(
            "v0 brain {:?}: {} records are in a supersede cycle",
            b.name,
            b.records.len() - seen.len()
        ));
    }
    Ok(out)
}

fn rm_dir(p: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn ts(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn kind_str(k: Kind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn unhashed(r: &Record) -> bool {
    r.evidence.iter().any(|e| {
        e.etype == EvidenceType::File
            && !e.reference.rsplit_once('@').is_some_and(|(p, sha)| {
                !p.is_empty()
                    && sha.len() >= MIN_HASH_HEX
                    && sha.chars().all(|c| c.is_ascii_hexdigit())
            })
    })
}

fn oversize(r: &Record) -> bool {
    oversize_body(r.kind, &r.body)
}

fn oversize_body(kind: Kind, body: &str) -> bool {
    // Tagging only (v0 history is carried, not refused), but priced
    // with the same corrected accounting `standards::check` uses, so
    // bodies in the est<=600<accounted band are not missed (M1).
    kind != Kind::Source && TokenCounter::count_accounted(body) > BODY_CAP_TOKENS
}

/// The v1 name of a v0 brain, through `--rename` or the default mapping.
fn v1_name(v0: &str, renames: &HashMap<String, String>) -> Option<BrainName> {
    let target = renames.get(v0).cloned().unwrap_or_else(|| default_name(v0));
    BrainName::parse(&target).ok()
}

/// `record` evidence rewritten exactly as links are (§2: persisted
/// canonically): its brain through the name mapping, its entity through
/// the chain table, the shape (chunk range, row) kept. Anything that does
/// not parse as a pointer is carried verbatim.
fn rewrite_evidence(
    evidence: &[brain_core::record::Evidence],
    table: &HashMap<(String, String), (BrainName, String)>,
    renames: &HashMap<String, String>,
    origin: &brain_core::HostOrigin,
) -> Vec<brain_core::record::Evidence> {
    evidence
        .iter()
        .map(|e| {
            let mut e = e.clone();
            if e.etype != EvidenceType::Record {
                return e;
            }
            let Ok(p) = Pointer::parse(&e.reference) else {
                return e;
            };
            let v0_brain = p.brain().to_string();
            let mapped = match &p {
                Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. } => table
                    .get(&(v0_brain.clone(), entity.clone()))
                    .map(|(b, head)| (b.clone(), Some(head.clone()))),
                Pointer::Row { .. } => None,
            }
            .or_else(|| v1_name(&v0_brain, renames).map(|b| (b, None)));
            let Some((brain, head)) = mapped else {
                return e;
            };
            let Ok(canonical) = brain.canonical(origin) else {
                return e;
            };
            let p = match (p, head) {
                (Pointer::Record { .. }, Some(h)) => Pointer::record(canonical, h),
                (Pointer::Chunk { range, .. }, Some(h)) => Pointer::chunk(canonical, h, range),
                (other, _) => other.with_brain(canonical),
            };
            e.reference = p.to_string();
            e
        })
        .collect()
}

/// Import v0 brains into the v1 home `state` serves. Runs standalone,
/// holding the v1 home's lock (the daemon is down), with the host's
/// encoders. A failure on one brain stops the run; brains already
/// imported stay (each is complete — the run is resumable with `--only`).
pub async fn migrate(state: &AppState, opts: &MigrateOptions) -> Result<Vec<BrainReport>, String> {
    let brains_dir = opts.from.join("brains");
    let renames: HashMap<String, String> = opts.renames.iter().cloned().collect();
    let unlisted = |e: std::io::Error| format!("{}: {e}", brains_dir.display());
    // A v0 brain's directory is its name: select before probing or reading,
    // so one unreadable brain never blocks importing the others.
    let mut dirs = Vec::new();
    for entry in std::fs::read_dir(&brains_dir).map_err(unlisted)? {
        let dir = entry.map_err(unlisted)?.path();
        let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let selected = opts.only.is_empty() || opts.only.iter().any(|o| o == dir_name);
        if selected && is_v0_brain(&dir)? {
            dirs.push(dir);
        }
    }
    dirs.sort();
    let mut brains = Vec::new();
    for d in &dirs {
        brains.push(read_brain(d, &renames)?);
    }
    for want in &opts.only {
        if !brains.iter().any(|b| &b.name == want) {
            return Err(format!(
                "no v0 brain {want:?} under {}",
                brains_dir.display()
            ));
        }
    }
    let mut targets = HashSet::new();
    for b in &brains {
        if !targets.insert(b.v1.clone()) {
            return Err(format!("two v0 brains map to {}: pass --rename", b.v1));
        }
        // Links and evidence are written under the canonical name: one
        // that has none is refused here, before anything is staged.
        b.v1.canonical(&state.origin).map_err(|e| {
            format!(
                "v0 brain {:?} maps to {}: {e}: pass --rename {}=<shorter name>",
                b.name, b.v1, b.name
            )
        })?;
        let exists = state
            .catalog
            .get(&b.v1)
            .map_err(|e| e.to_string())?
            .is_some()
            || state.home.brain_dir(&b.v1).join(STATE_DB).exists();
        if !opts.dry_run && exists {
            return Err(format!(
                "v1 brain {} already exists (imported before?): delete it or --rename {}=<other>",
                b.v1, b.name
            ));
        }
    }

    // Pass 1: every chain of every brain, so links across brains rewrite
    // through one table: (v0 brain, member id) → (v1 name, head id).
    let mut all_chains: Vec<Vec<Vec<String>>> = Vec::new();
    let mut table: HashMap<(String, String), (BrainName, String)> = HashMap::new();
    for b in &brains {
        let cs = chains(b)?;
        for c in &cs {
            let head = c.last().expect("non-empty chain").clone();
            for m in c {
                table.insert((b.name.clone(), m.clone()), (b.v1.clone(), head.clone()));
            }
        }
        all_chains.push(cs);
    }
    let pinned: Vec<String> = opts
        .pin
        .clone()
        .unwrap_or_else(|| DEFAULT_PINNED.iter().map(|s| s.to_string()).collect());

    // Pass 2: write.
    let mut reports = Vec::new();
    for (b, cs) in brains.iter().zip(&all_chains) {
        let description = format!(
            "{} brain imported from v0 `{}`{}{}",
            b.scope,
            b.name,
            b.parent
                .as_deref()
                .map(|p| format!(" (plan of `{p}`)"))
                .unwrap_or_default(),
            if b.topics.is_empty() {
                String::new()
            } else {
                format!(": {}", b.topics.join(", "))
            }
        );
        let is_pinned = pinned.iter().any(|p| p == b.v1.as_str());
        let mut report = BrainReport {
            v0: b.name.clone(),
            v1: b.v1.to_string(),
            description: description.clone(),
            pinned: is_pinned,
            records: b.records.len(),
            entities: cs.len(),
            versions: 0,
            tombstoned: 0,
            aliases: cs.iter().map(|c| c.len() - 1).sum(),
            links: 0,
            links_unresolved: 0,
            oversize: b.records.values().filter(|r| oversize(r)).count(),
            unhashed: b.records.values().filter(|r| unhashed(r)).count(),
        };
        // Each brain is built in STAGING, outside `brains/` (so neither the
        // catalog nor the daemon can see it), and moved into place only
        // once every version, tombstone and alias has landed: an
        // interrupted import is invisible and its rerun starts clean.
        let stage_dir = state.home.root().join(STAGING).join(b.v1.rel_path());
        let open = if opts.dry_run {
            None
        } else {
            rm_dir(&stage_dir)?;
            let id = state.embedder.id();
            let manifest = Manifest {
                brain: b.v1.clone(),
                description: description.clone(),
                origin: state.origin.clone(),
                model: id.model.clone(),
                model_revision: id.revision.clone(),
                model_dim: id.dim,
                pinned: is_pinned,
                default_window_days: None,
                created_at: chrono::Utc::now(),
            };
            let partition = Partition::create(&stage_dir, &manifest)
                .map_err(|e| format!("stage {}: {e}", b.v1))?;
            // M4: the chunks below are embedded fresh by `embed_chunks`
            // under this process's embed-text mode — stamp that format,
            // or the populated partition reads as legacy v1 (absent
            // stamp) and refuses at first open.
            partition
                .set_embed_text_format(brain_embed::current_embed_text_format())
                .map_err(|e| format!("stage {}: {e}", b.v1))?;
            let knowledge = Knowledge::open_or_create(&partition.lance_dir(), id.dim)
                .await
                .map_err(|e| format!("stage {}: {e}", b.v1))?;
            Some((partition, knowledge))
        };
        for chain in cs {
            let head = chain.last().expect("non-empty");
            for (pos, member) in chain.iter().enumerate() {
                let r = &b.records[member];
                let is_head = pos + 1 == chain.len();
                let mut links = Vec::new();
                for l in &r.links {
                    report.links += 1;
                    let rel = serde_json::to_value(l.rel)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default();
                    let key = (l.to.brain.clone(), l.to.record.to_string());
                    let (brain, entity) = match table.get(&key) {
                        Some((v1, head)) => (v1.clone(), head.clone()),
                        None => {
                            report.links_unresolved += 1;
                            match v1_name(&l.to.brain, &renames) {
                                Some(n) => (n, l.to.record.to_string()),
                                None => continue,
                            }
                        }
                    };
                    // Imported brains were checked up front; an unresolved
                    // target with no canonical form is dropped, like one
                    // with no v1 name.
                    let Ok(canonical) = brain.canonical(&state.origin) else {
                        continue;
                    };
                    links.push((rel, Pointer::record(canonical, entity).to_string()));
                }
                let mut tags = r.tags.clone();
                if oversize(r) {
                    tags.push(TAG_OVERSIZE.to_string());
                }
                if unhashed(r) {
                    tags.push(TAG_UNHASHED.to_string());
                }
                let mut origin = serde_json::to_value(&r.origin).unwrap_or(json!({}));
                origin["migrated_from"] = json!(format!("v0:{}:{member}", b.name));
                let row = RecordRow {
                    entity_id: head.clone(),
                    version_id: ulid::Ulid::new().to_string(),
                    rev: 0,
                    created_at: ts(r.updated_at),
                    kind: kind_str(r.kind),
                    tier: serde_json::to_value(r.tier)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "learned".into()),
                    title: r.title.clone(),
                    body: r.body.clone(),
                    topics: r.topics.clone(),
                    tags,
                    confidence: r.confidence.clamp(0.0, 1.0),
                    needs_evidence: !r.kind.evidence_satisfied(&r.evidence),
                    evidence: serde_json::to_string(&rewrite_evidence(
                        &r.evidence,
                        &table,
                        &renames,
                        &state.origin,
                    ))
                    .map_err(|e| e.to_string())?,
                    links,
                    origin: origin.to_string(),
                    tombstone: false,
                    reason: Some(if pos == 0 {
                        format!("migrated from v0 {}:{member}", b.name)
                    } else {
                        format!(
                            "migrated from v0 {}:{member} (supersedes {})",
                            b.name,
                            chain[pos - 1]
                        )
                    }),
                    query: None,
                };
                // Only the current version is embedded: the others are
                // history, and a tombstoned head carries no chunks at all.
                let live_head = is_head && !r.tombstone;
                report.versions += 1;
                let Some((partition, knowledge)) = &open else {
                    continue;
                };
                let chunks = if live_head {
                    let embedded = embed_chunks(state, &row.title, &row.body, r.kind)
                        .await
                        .map_err(|e| e.to_string())?;
                    build_chunk_rows(&row, embedded)
                } else {
                    vec![]
                };
                let mut tomb = None;
                if is_head && r.tombstone {
                    let mut t = row.clone();
                    t.version_id = ulid::Ulid::new().to_string();
                    t.tombstone = true;
                    t.links = vec![];
                    t.reason = Some(format!("tombstoned in v0 {}:{member}", b.name));
                    tomb = Some(t);
                }
                // Historical seam (E3): imported versions queue NO
                // bus events — history is not fresh completions.
                brain_store::publish_historical(partition, knowledge, row, chunks)
                    .await
                    .map_err(|e| format!("{}: publish {member}: {e}", b.v1))?;
                if let Some(t) = tomb {
                    report.versions += 1;
                    brain_store::publish_historical(partition, knowledge, t, vec![])
                        .await
                        .map_err(|e| format!("{}: tombstone {member}: {e}", b.v1))?;
                }
                if !is_head {
                    partition
                        .add_alias(member, head)
                        .map_err(|e| e.to_string())?;
                }
            }
            if b.records[head].tombstone {
                report.tombstoned += 1;
                if open.is_none() {
                    report.versions += 1;
                }
            }
        }
        if let Some((partition, knowledge)) = open {
            // Close the handles (SQLite folds its WAL on the last close),
            // then move the finished partition in and register it. A
            // partition IS its state.sqlite (the catalog and the preflight
            // look for nothing else), so that moves last: an interrupted
            // move leaves only debris without one, which a rerun clears.
            drop(knowledge);
            drop(partition);
            let target = state.home.brain_dir(&b.v1);
            std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
            let entries = [
                LANCE_DIR.to_string(),
                format!("{STATE_DB}-wal"),
                format!("{STATE_DB}-shm"),
                STATE_DB.to_string(),
            ];
            // Only the partition's own entries: the directory may also hold
            // the brains nested under this name.
            for entry in &entries[..3] {
                let debris = target.join(entry);
                if debris.is_dir() {
                    rm_dir(&debris)?;
                } else if debris.exists() {
                    std::fs::remove_file(&debris)
                        .map_err(|e| format!("{}: {e}", debris.display()))?;
                }
            }
            for entry in &entries {
                let from = stage_dir.join(entry);
                if from.exists() {
                    std::fs::rename(&from, target.join(entry))
                        .map_err(|e| format!("move {} into place: {e}", from.display()))?;
                }
            }
            rm_dir(&stage_dir)?;
            state
                .catalog
                .rescan(&state.home.brains_dir())
                .map_err(|e| e.to_string())?;
        }
        reports.push(report);
    }
    if !opts.dry_run {
        rm_dir(&state.home.root().join(STAGING))?;
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversize_uses_corrected_accounting_not_est_tokens() {
        let body = "word ".repeat(480); // est 600, accounted >600
        assert_eq!(brain_core::chunk::est_tokens(&body), 600);
        if brain_core::chunk::AccountingMode::from_env()
            != brain_core::chunk::AccountingMode::LegacyEst
        {
            assert!(oversize_body(Kind::Skill, &body));
        } else {
            assert!(!oversize_body(Kind::Skill, &body));
        }
        assert!(!oversize_body(Kind::Source, &body));
        assert!(!oversize_body(Kind::Skill, "short"));
    }
}
