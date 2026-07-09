//! Export/import (§11.2–§11.3): self-contained export directories, the
//! audience privacy filter, and idempotent merge semantics.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::brain::Brain;
use crate::config::ModelPin;
use crate::error::{BrainError, Result};
use crate::journal::{Actor, Op};
use crate::record::{Record, Tier};
use crate::store::Snapshot;

/// Who gets to read the export (§11.2 privacy boundary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    /// Full fidelity: host-to-host transfer.
    #[default]
    Host,
    /// Repo-committed: transcript-derived records excluded unless marked
    /// shareable (v0: excluded, the shareable flag arrives with promotion).
    Repo,
}

/// Which tiers to include; `tier: seed` exports the corpus as a portable
/// unit (§12.5 corpus utilities).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TierFilter {
    #[default]
    All,
    SeedOnly,
}

/// On-disk shape of the record set (§11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// records.jsonl / tombstones.jsonl — compact host-to-host transfer.
    #[default]
    Jsonl,
    /// records/<ulid>.json, one pretty-printed file per record — the
    /// git-native checked-in layout: adds never conflict, same-record edits
    /// conflict at file granularity with reviewable diffs, and disjoint
    /// field edits merge automatically.
    Split,
}

/// `manifest.json` (§11.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportManifest {
    pub schema_version: u32,
    pub brain: String,
    pub scope: String,
    pub record_count: usize,
    pub tombstone_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<ModelPin>,
    pub journal_head_seq: u64,
    pub journal_head_hash: String,
    pub audience: Audience,
    /// True when the export was tier-filtered (`tier: seed`). A filtered
    /// export is a SUBSET — importing it with `mode=replace` would tombstone
    /// every learned record as "absent from export", so import refuses.
    #[serde(default)]
    pub seed_only: bool,
    pub exported_at: DateTime<Utc>,
    pub host: String,
}

pub struct ExportOptions {
    pub audience: Audience,
    pub tier: TierFilter,
    pub host: String,
    pub layout: Layout,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            audience: Audience::Host,
            tier: TierFilter::All,
            host: "unknown".into(),
            layout: Layout::Jsonl,
        }
    }
}

/// Bridges a `spawn_blocking` join failure (task panic) into `BrainError`'s
/// existing `Io` variant — every blocking task below only ever does fallible
/// fs I/O, so a dedicated error variant isn't warranted for this rare path.
fn join_err(e: tokio::task::JoinError) -> BrainError {
    BrainError::Io(std::io::Error::other(format!(
        "spawn_blocking panicked: {e}"
    )))
}

/// Export a brain into `out_dir` (§11.2 layout): manifest.json,
/// records.jsonl (live), tombstones.jsonl, journal/ (copied segments),
/// markdown/ (per-topic human audit view).
pub async fn export_brain(
    brain: &Brain,
    out_dir: &Path,
    opts: &ExportOptions,
) -> Result<ExportManifest> {
    // A reused out_dir must not keep a previous export's artifacts: a repo
    // export over an old host export would leave full-fidelity journal
    // segments behind the §11.2 privacy boundary. But the cleanup deletes
    // recursively, and `out` is caller-supplied — so it only ever runs
    // against a directory that IS a prior export (manifest.json present) or
    // is empty. Exporting into some unrelated project directory must refuse,
    // not eat its records/ and journal/ subtrees. Sync fs work, zero
    // `.await` inside — off the async executor thread (§13.2 convention,
    // crates/brain-embed/src/candle_embed.rs).
    {
        let out_dir = out_dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<()> {
            fs::create_dir_all(&out_dir)?;
            let is_prior_export = out_dir.join("manifest.json").is_file();
            let is_empty = fs::read_dir(&out_dir)?.next().is_none();
            if !is_prior_export && !is_empty {
                return Err(BrainError::InvalidConfig(format!(
                    "refusing to export into non-empty {:?}: it is not a prior export \
                     (no manifest.json) and cleanup would delete unrelated files",
                    out_dir.display().to_string(),
                )));
            }
            for f in ["manifest.json", "records.jsonl", "tombstones.jsonl"] {
                let p = out_dir.join(f);
                if p.exists() {
                    fs::remove_file(&p)?;
                }
            }
            for d in ["journal", "markdown", "records", "tombstones"] {
                let p = out_dir.join(d);
                if p.exists() {
                    fs::remove_dir_all(&p)?;
                }
            }
            Ok(())
        })
        .await
        .map_err(join_err)??;
    }

    let snap = brain.snapshot().await?;
    let all = snap.scan().await?;
    // Read the head BEFORE copying journal segments: appends may land during
    // the copy, and a manifest head beyond the copied journal would make the
    // export unverifiable on the importing host. snapshot ≤ head ≤ copy.
    let (seq, hash) = brain.journal_head().await;

    let included = |r: &Record| -> bool {
        if matches!(opts.tier, TierFilter::SeedOnly) && r.tier != Tier::Seed {
            return false;
        }
        // §11.2 privacy boundary: repo exports exclude conversation-derived
        // records until marked shareable.
        !(opts.audience == Audience::Repo && r.transcript_derived())
    };

    let mut live = Vec::new();
    let mut tombstones = Vec::new();
    for r in all.into_iter().filter(|r| included(r)) {
        if r.tombstone {
            tombstones.push(r);
        } else {
            live.push(r);
        }
    }
    live.sort_by_key(|r| r.id);
    tombstones.sort_by_key(|r| r.id);

    // §11.2: a repo export carries shared knowledge, not host-local telemetry.
    // Zero the per-host usage/verification fields so the checked-in files don't
    // churn (or conflict) on another host's usage, and a reconcile can preserve
    // each host's own signal rather than clobbering it (see import_brain).
    if opts.audience == Audience::Repo {
        for r in live.iter_mut().chain(tombstones.iter_mut()) {
            r.strip_host_telemetry();
        }
    }

    let record_count = live.len();
    let tombstone_count = tombstones.len();

    // records.jsonl/tombstones.jsonl (or split dirs), journal copy, and
    // markdown writes are all sync fs work with zero `.await` inside — one
    // blocking closure over owned data.
    {
        let out_dir = out_dir.to_path_buf();
        let journal_dir = brain.journal_dir();
        let audience = opts.audience;
        let layout = opts.layout;
        let live = live;
        let tombstones = tombstones;
        tokio::task::spawn_blocking(move || -> Result<()> {
            match layout {
                Layout::Jsonl => {
                    write_jsonl(&out_dir.join("records.jsonl"), &live)?;
                    write_jsonl(&out_dir.join("tombstones.jsonl"), &tombstones)?;
                }
                Layout::Split => {
                    write_split(&out_dir.join("records"), &live)?;
                    write_split(&out_dir.join("tombstones"), &tombstones)?;
                }
            }

            // Journal segments: complete history rides along (host audience
            // only — journals carry full record states, so the repo filter
            // applies).
            if audience == Audience::Host {
                let jdir = out_dir.join("journal");
                fs::create_dir_all(&jdir)?;
                for entry in fs::read_dir(&journal_dir)? {
                    let p = entry?.path();
                    if p.extension().is_some_and(|x| x == "jsonl") {
                        fs::copy(&p, jdir.join(p.file_name().unwrap()))?;
                    }
                }
            }

            write_markdown(&out_dir.join("markdown"), &live)?;
            Ok(())
        })
        .await
        .map_err(join_err)??;
    }

    let manifest = ExportManifest {
        schema_version: 1,
        brain: brain.name.clone(),
        // serde, not Debug: a future multi-word variant must keep matching
        // the wire spelling brain.toml uses.
        scope: serde_json::to_value(brain.config.scope)?
            .as_str()
            .unwrap_or("global")
            .to_string(),
        record_count,
        tombstone_count,
        encoder: brain.config.encoder.clone(),
        journal_head_seq: seq,
        journal_head_hash: hash,
        audience: opts.audience,
        seed_only: matches!(opts.tier, TierFilter::SeedOnly),
        exported_at: Utc::now(),
        host: opts.host.clone(),
    };
    // Serialize before the blocking write so `manifest` can still be
    // returned; the fs::write is the only blocking work here.
    let manifest_bytes = match opts.layout {
        Layout::Jsonl => serde_json::to_vec_pretty(&manifest)?,
        // Split manifests are byte-stable: no timestamps, hosts, journal
        // heads, or counts — a checked-in export must not diff (or
        // conflict) unless record content actually changed.
        Layout::Split => {
            let mut lite = serde_json::json!({
                "schema_version": 1,
                "layout": "split",
                "brain": manifest.brain,
                "scope": manifest.scope,
                "audience": serde_json::to_value(opts.audience)?,
            });
            // Only when set, so existing all-tier checked-in manifests stay
            // byte-identical.
            if manifest.seed_only {
                lite["seed_only"] = serde_json::json!(true);
            }
            serde_json::to_vec_pretty(&lite)?
        }
    };
    {
        let out_dir = out_dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<()> {
            fs::write(out_dir.join("manifest.json"), manifest_bytes)?;
            Ok(())
        })
        .await
        .map_err(join_err)??;
    }
    Ok(manifest)
}

fn write_jsonl(path: &Path, records: &[Record]) -> Result<()> {
    let mut buf = Vec::new();
    for r in records {
        buf.extend(serde_json::to_vec(r)?);
        buf.push(b'\n');
    }
    fs::write(path, buf)?;
    Ok(())
}

/// One pretty-printed file per record, named by ULID (§11.2 split layout).
/// serde field order is declaration order, so files are deterministic:
/// byte-identical until the record itself changes.
fn write_split(dir: &Path, records: &[Record]) -> Result<()> {
    fs::create_dir_all(dir)?;
    for r in records {
        let mut buf = serde_json::to_vec_pretty(r)?;
        buf.push(b'\n');
        fs::write(dir.join(format!("{}.json", r.id)), buf)?;
    }
    Ok(())
}

/// Human audit surface (§11.2): one file per top-level topic, INDEX.md TOC.
///
/// Topic strings arrive from `learn` unvalidated, but here they become
/// filenames — sanitize hard: charset whitelist, length cap (one oversized
/// topic would otherwise ENAMETOOLONG every future export of the brain), and
/// `INDEX` reserved (a topic literally named "INDEX" would be silently
/// overwritten by the TOC below).
fn topic_file_key(topic: &str) -> String {
    let mut key: String = topic
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(100)
        .collect();
    if key.is_empty() || key.eq_ignore_ascii_case("index") {
        key = format!("topic-{key}");
    }
    key
}

fn write_markdown(dir: &Path, live: &[Record]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut by_topic: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in live {
        let key = r
            .topics
            .first()
            .map(|t| topic_file_key(t))
            .unwrap_or_else(|| "untagged".into());
        by_topic.entry(key).or_default().push(r);
    }

    let mut index = String::from("# Export index\n\n| Topic file | Records |\n|---|---|\n");
    for (topic, records) in &by_topic {
        index.push_str(&format!(
            "| [{topic}.md]({topic}.md) | {} |\n",
            records.len()
        ));
        let mut md = format!("# {topic}\n");
        for r in records {
            md.push_str(&format!(
                "\n## {}\n\n- id: `{}` · kind: `{:?}` · tier: `{:?}` · confidence: {:.2}{}\n",
                r.title,
                r.id,
                r.kind,
                r.tier,
                r.confidence,
                if r.needs_evidence {
                    " · **needs evidence**"
                } else {
                    ""
                },
            ));
            for e in &r.evidence {
                md.push_str(&format!("- evidence ({:?}): `{}`\n", e.etype, e.reference));
            }
            if let Some(s) = r.superseded_by {
                md.push_str(&format!("- superseded by `{s}`\n"));
            }
            md.push_str(&format!("\n{}\n", r.body));
        }
        fs::write(dir.join(format!("{topic}.md")), md)?;
    }
    fs::write(dir.join("INDEX.md"), index)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportMode {
    #[default]
    Merge,
    Replace,
    /// Post-git-merge authority (§11.3 knowledge-repo sync): a record present in the
    /// export wins over the local copy unconditionally — the checked-in
    /// file IS the human conflict resolution, and `updated_at` must not
    /// overrule it. Records absent from the export are kept (they are
    /// local learnings not yet shared), which is what separates this from
    /// Replace. Checked-in deletions therefore travel as tombstones, never as
    /// file removals.
    Reconcile,
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub tombstoned: usize,
    pub skipped: usize,
}

/// Import an export directory (§11.3). Merge: union by id; same-id conflict
/// → newer `updated_at` wins, journaled as a merge entry; tombstones win
/// over live. Idempotent: re-importing the same export is a no-op.
pub async fn import_brain(
    brain: &Brain,
    export_dir: &Path,
    mode: ImportMode,
    actor: Actor,
) -> Result<ImportReport> {
    // Lenient manifest: split-layout knowledge-repo manifests are deterministic and
    // omit the volatile fields (host, journal head, timestamps).
    #[derive(Deserialize)]
    struct ManifestLite {
        #[serde(default)]
        host: Option<String>,
        #[serde(default)]
        journal_head_seq: Option<u64>,
        #[serde(default)]
        audience: Option<Audience>,
        #[serde(default)]
        seed_only: bool,
    }
    // manifest.json + records (jsonl or split dirs) reads are sync fs work
    // with zero `.await` inside — one blocking closure over owned data.
    let (manifest, mut incoming, split_layout): (ManifestLite, Vec<Record>, bool) = {
        let export_dir = export_dir.to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<(ManifestLite, Vec<Record>, bool)> {
            let manifest: ManifestLite =
                serde_json::from_slice(&fs::read(export_dir.join("manifest.json"))?)?;
            // Layout detection: a records/ directory means split; else jsonl.
            let split = export_dir.join("records").is_dir();
            let incoming = if split {
                let mut v = read_split(&export_dir.join("records"))?;
                v.extend(read_split(&export_dir.join("tombstones"))?);
                v
            } else {
                let mut v = read_jsonl(&export_dir.join("records.jsonl"))?;
                v.extend(read_jsonl(&export_dir.join("tombstones.jsonl"))?);
                v
            };
            Ok((manifest, incoming, split))
        })
        .await
        .map_err(join_err)??
    };
    incoming.sort_by_key(|r| r.id);

    // A tier-filtered export is a subset of the brain: replace-importing it
    // would tombstone every learned record as "absent from export".
    if mode == ImportMode::Replace && manifest.seed_only {
        return Err(BrainError::InvalidConfig(
            "this export is tier-filtered (seed only) — mode=replace would tombstone every \
             non-seed record; import it with mode=merge or mode=reconcile"
                .into(),
        ));
    }
    // Split layout is the checked-in knowledge-repo shape; a hand-edited or
    // legacy manifest missing `audience` must not default to Host semantics,
    // which would clobber this host's telemetry with the file's zeros.
    let audience = manifest.audience.or(if split_layout {
        Some(Audience::Repo)
    } else {
        None
    });

    let mut report = ImportReport::default();
    let snap = brain.snapshot().await?;
    let now = Utc::now();
    let reason = Some(match (&manifest.host, manifest.journal_head_seq) {
        (Some(h), Some(s)) => format!("import from {h} export (journal head {s})"),
        _ => "import from checked-in export".to_string(),
    });

    if mode == ImportMode::Replace {
        // Wipe and rebuild: journal a purge... v0 keeps it simple by
        // tombstoning everything absent from the export — as ONE batch
        // (`incoming` is sorted, so absence is a binary search; the old
        // per-record apply journaled a full store rewrite per tombstone).
        let existing = snap.scan().await?;
        let mut dead_batch = Vec::new();
        for r in existing {
            if incoming.binary_search_by_key(&r.id, |i| i.id).is_err() && !r.tombstone {
                let mut dead = r;
                dead.tombstone = true;
                dead.updated_at = now;
                dead_batch.push(dead);
            }
        }
        if !dead_batch.is_empty() {
            report.tombstoned = dead_batch.len();
            brain
                .apply_batch(Op::Forget, actor.clone(), reason.clone(), dead_batch, now)
                .await?;
        }
    }

    let mut batch = Vec::new();
    for mut r in incoming {
        // Records travel between brains under the destination's name; ids
        // stay stable (ULIDs, host-unique — §11.3 merge keys on them).
        r.brain = brain.name.clone();
        match snap.get(r.id).await? {
            None => {
                report.added += 1;
                batch.push(r);
            }
            Some(local) => {
                // Host-local telemetry is not shared knowledge. A repo export
                // has it stripped, so preserve THIS host's signal instead of
                // overwriting it with zeros; a host export carries full
                // fidelity, so take it as-is. This also keeps `r != local`
                // below from firing on telemetry alone and rewriting the record
                // on every reconcile.
                if audience == Some(Audience::Repo) {
                    // Usage telemetry is host-local and content-independent.
                    r.utility = local.utility;
                    r.last_accessed_at = local.last_accessed_at;
                    r.access_count = local.access_count;
                    // Verification recency is bound to the content it verified:
                    // keep it only when the verification-relevant fields are
                    // unchanged. New body/evidence from the checked-in file was
                    // never verified on this host, so it must re-ground — leave
                    // r.last_verified_at as the file's stripped `None`.
                    if r.body == local.body && r.evidence == local.evidence {
                        r.last_verified_at = local.last_verified_at;
                    }
                }
                // Merge: tombstones win over live (a forget anywhere is a
                // forget everywhere); otherwise newer updated_at wins.
                // Reconcile: the file is authoritative — a human already
                // resolved any conflict in git, so no heuristic applies.
                // Replace: the export IS the target state — a "replace" that
                // preserved newer local content wasn't a replace at all.
                let incoming_wins = match mode {
                    ImportMode::Reconcile | ImportMode::Replace => true,
                    ImportMode::Merge => {
                        (r.tombstone && !local.tombstone)
                            || ((r.tombstone || !local.tombstone)
                                && r.updated_at > local.updated_at)
                    }
                };
                if incoming_wins && r != local {
                    report.updated += 1;
                    batch.push(r);
                } else {
                    report.skipped += 1;
                }
            }
        }
    }
    if !batch.is_empty() {
        brain
            .apply_batch(Op::Import, actor, reason, batch, now)
            .await?;
    }
    Ok(report)
}

/// Read every `*.json` record file in a split-layout directory.
fn read_split(dir: &Path) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for entry in rd {
        let p = entry?.path();
        if p.extension().is_some_and(|x| x == "json") {
            out.push(serde_json::from_slice(&fs::read(&p)?)?);
        }
    }
    Ok(out)
}

fn read_jsonl(path: &Path) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for line in BufReader::new(file).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            out.push(serde_json::from_str(&line)?);
        }
    }
    Ok(out)
}

/// Convenience: default export path `<brain dir>/exports/<name>-<ts>/`.
pub fn default_export_dir(brain: &Brain) -> PathBuf {
    brain.dir.join("exports").join(format!(
        "{}-{}",
        brain.name,
        Utc::now().format("%Y-%m-%dT%H-%M-%SZ")
    ))
}

/// Verify a brain's journal chain end-to-end (brainctl journal-verify).
pub fn verify_journal(brain_dir: &Path) -> Result<u64> {
    let journal = crate::journal::Journal::open(brain_dir.join("journal"))?;
    let mut n = 0u64;
    journal.replay(|_| {
        n += 1;
        Ok(())
    })?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::BrainRegistry;
    use crate::config::BrainScope;
    use crate::record::{Evidence, EvidenceType, Kind, Origin};

    fn actor() -> Actor {
        Actor {
            host: "t".into(),
            agent: "t".into(),
            session: None,
            job: None,
        }
    }

    fn record(brain: &str, title: &str, topics: &[&str]) -> Record {
        let mut r = Record::new(
            brain,
            Kind::Fact,
            title,
            "body",
            vec![Evidence {
                etype: EvidenceType::File,
                reference: "src/lib.rs@abc".into(),
                note: None,
                expect: None,
                interactive_ok: false,
            }],
            0.8,
            Origin::default(),
            Utc::now(),
        );
        r.topics = topics.iter().map(|s| s.to_string()).collect();
        r
    }

    #[tokio::test]
    async fn export_import_round_trip_is_identical_and_idempotent() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let a = reg_a
            .create("perf", BrainScope::Global, None)
            .await
            .unwrap();
        let r1 = record("perf", "one", &["rust/async"]);
        let mut r2 = record("perf", "two", &["db/lancedb"]);
        r2.tombstone = true;
        a.apply(Op::Learn, actor(), None, r1.clone(), Utc::now())
            .await
            .unwrap();
        a.apply(Op::Learn, actor(), None, r2.clone(), Utc::now())
            .await
            .unwrap();

        let manifest = export_brain(&a, out.path(), &ExportOptions::default())
            .await
            .unwrap();
        assert_eq!(manifest.record_count, 1);
        assert_eq!(manifest.tombstone_count, 1);
        assert!(out.path().join("markdown/INDEX.md").is_file());
        assert!(out.path().join("journal").is_dir());

        // Import on host B (M3 exit shape): state matches.
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let b = reg_b
            .create("perf", BrainScope::Global, None)
            .await
            .unwrap();
        let rep = import_brain(&b, out.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert_eq!(rep.added, 2);

        let live_a: Vec<_> = a.snapshot().await.unwrap().scan().await.unwrap();
        let live_b: Vec<_> = b.snapshot().await.unwrap().scan().await.unwrap();
        assert_eq!(live_a, live_b);

        // Idempotent: second import is a no-op.
        let rep2 = import_brain(&b, out.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert_eq!(rep2.added + rep2.updated + rep2.tombstoned, 0);
        assert_eq!(rep2.skipped, 2);
    }

    /// §11.2 privacy boundary on a reused out_dir: a repo export over an
    /// old host export must not leave the host journal (full record
    /// states) behind.
    #[tokio::test]
    async fn repo_export_clears_stale_host_artifacts() {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let reg = BrainRegistry::open(root.path()).await.unwrap();
        let a = reg.create("perf", BrainScope::Global, None).await.unwrap();
        a.apply(
            Op::Learn,
            actor(),
            None,
            record("perf", "one", &["t"]),
            Utc::now(),
        )
        .await
        .unwrap();

        export_brain(&a, out.path(), &ExportOptions::default())
            .await
            .unwrap();
        assert!(out.path().join("journal").is_dir());

        export_brain(
            &a,
            out.path(),
            &ExportOptions {
                audience: Audience::Repo,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            !out.path().join("journal").exists(),
            "stale host journal survived"
        );
    }

    #[tokio::test]
    async fn merge_conflicts_newer_wins_tombstones_win() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let a = reg_a
            .create("perf", BrainScope::Global, None)
            .await
            .unwrap();
        let b = reg_b
            .create("perf", BrainScope::Global, None)
            .await
            .unwrap();

        let base = record("perf", "shared", &[]);
        a.apply(Op::Learn, actor(), None, base.clone(), Utc::now())
            .await
            .unwrap();
        // B has an older copy…
        let mut older = base.clone();
        older.body = "older local edit".into();
        older.updated_at = base.updated_at - chrono::Duration::days(1);
        b.apply(Op::Learn, actor(), None, older, Utc::now())
            .await
            .unwrap();
        // …and A's copy was freshly edited.
        let mut newer = base.clone();
        newer.body = "newer remote edit".into();
        newer.updated_at = base.updated_at + chrono::Duration::days(1);
        a.apply(Op::Relearn, actor(), None, newer.clone(), Utc::now())
            .await
            .unwrap();

        export_brain(&a, out.path(), &ExportOptions::default())
            .await
            .unwrap();
        let rep = import_brain(&b, out.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert_eq!(rep.updated, 1);
        assert_eq!(
            b.get(base.id).await.unwrap().unwrap().body,
            "newer remote edit"
        );

        // Tombstone on A wins over B's live record even if B's is newer.
        let mut dead = newer.clone();
        dead.tombstone = true;
        dead.updated_at = newer.updated_at - chrono::Duration::hours(1);
        a.apply(Op::Forget, actor(), None, dead, Utc::now())
            .await
            .unwrap();
        let out2 = tempfile::tempdir().unwrap();
        export_brain(&a, out2.path(), &ExportOptions::default())
            .await
            .unwrap();
        import_brain(&b, out2.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert!(b.get(base.id).await.unwrap().unwrap().tombstone);
    }

    #[tokio::test]
    async fn repo_audience_excludes_transcript_derived() {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let reg = BrainRegistry::open(root.path()).await.unwrap();
        let brain = reg.create("proj", BrainScope::Global, None).await.unwrap();

        let public = record("proj", "public fact", &[]);
        let mut private = record("proj", "from a conversation", &[]);
        private.evidence.push(Evidence {
            etype: EvidenceType::Transcript,
            reference: "~/.claude/projects/x.jsonl#L42".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        });
        brain
            .apply(Op::Learn, actor(), None, public.clone(), Utc::now())
            .await
            .unwrap();
        brain
            .apply(Op::Learn, actor(), None, private.clone(), Utc::now())
            .await
            .unwrap();

        let manifest = export_brain(
            &brain,
            out.path(),
            &ExportOptions {
                audience: Audience::Repo,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            manifest.record_count, 1,
            "transcript-derived record must be excluded"
        );
        // Repo exports also omit the journal (full record states inside).
        assert!(!out.path().join("journal").exists());
        let live = read_jsonl(&out.path().join("records.jsonl")).unwrap();
        assert_eq!(live[0].id, public.id);
    }

    #[tokio::test]
    async fn seed_tier_filter_exports_corpus_only() {
        let root = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let reg = BrainRegistry::open(root.path()).await.unwrap();
        let brain = reg.create("kb", BrainScope::Global, None).await.unwrap();

        let mut seed = record("kb", "seed doc", &[]);
        seed.tier = Tier::Seed;
        let learned = record("kb", "learned later", &[]);
        brain
            .apply(Op::Learn, actor(), None, seed.clone(), Utc::now())
            .await
            .unwrap();
        brain
            .apply(Op::Learn, actor(), None, learned, Utc::now())
            .await
            .unwrap();

        let manifest = export_brain(
            &brain,
            out.path(),
            &ExportOptions {
                tier: TierFilter::SeedOnly,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(manifest.record_count, 1);
        assert_eq!(
            read_jsonl(&out.path().join("records.jsonl")).unwrap()[0].id,
            seed.id
        );
    }

    /// §11.2 split layout: per-record files, deterministic manifest,
    /// byte-identical re-export, and full round-trip through import.
    #[tokio::test]
    async fn split_layout_round_trips_and_is_deterministic() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let a = reg_a
            .create("ebpf", BrainScope::Global, None)
            .await
            .unwrap();
        let r1 = record("ebpf", "one", &["probes"]);
        let mut r2 = record("ebpf", "two", &["maps"]);
        r2.tombstone = true;
        a.apply(Op::Learn, actor(), None, r1.clone(), Utc::now())
            .await
            .unwrap();
        a.apply(Op::Learn, actor(), None, r2.clone(), Utc::now())
            .await
            .unwrap();

        let opts = ExportOptions {
            audience: Audience::Repo,
            layout: Layout::Split,
            ..Default::default()
        };
        export_brain(&a, out.path(), &opts).await.unwrap();
        assert!(out.path().join(format!("records/{}.json", r1.id)).is_file());
        assert!(out
            .path()
            .join(format!("tombstones/{}.json", r2.id))
            .is_file());
        assert!(!out.path().join("records.jsonl").exists());

        // Determinism: exporting again with no changes is byte-identical.
        let before_manifest = fs::read(out.path().join("manifest.json")).unwrap();
        let before_r1 = fs::read(out.path().join(format!("records/{}.json", r1.id))).unwrap();
        export_brain(&a, out.path(), &opts).await.unwrap();
        assert_eq!(
            before_manifest,
            fs::read(out.path().join("manifest.json")).unwrap()
        );
        assert_eq!(
            before_r1,
            fs::read(out.path().join(format!("records/{}.json", r1.id))).unwrap()
        );
        // No volatile fields in the checked-in manifest.
        let m: serde_json::Value =
            serde_json::from_slice(&fs::read(out.path().join("manifest.json")).unwrap()).unwrap();
        assert!(m.get("exported_at").is_none() && m.get("journal_head_seq").is_none());

        // Round trip: import reads the split layout.
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let b = reg_b
            .create("ebpf", BrainScope::Global, None)
            .await
            .unwrap();
        let rep = import_brain(&b, out.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert_eq!(rep.added, 2);
        let rep2 = import_brain(&b, out.path(), ImportMode::Merge, actor())
            .await
            .unwrap();
        assert_eq!(rep2.skipped, 2);
    }

    /// §11.3 reconcile: the checked-in file wins over a NEWER local edit
    /// (git resolution is authoritative), while local-only records survive
    /// (unlike Replace).
    #[tokio::test]
    async fn reconcile_file_wins_and_keeps_local_only_records() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let a = reg_a.create("s3", BrainScope::Global, None).await.unwrap();
        let base = record("s3", "multipart threshold", &["upload"]);
        a.apply(Op::Learn, actor(), None, base.clone(), Utc::now())
            .await
            .unwrap();
        export_brain(
            &a,
            out.path(),
            &ExportOptions {
                layout: Layout::Split,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        // Host B: same record edited LATER than the export, plus a local-only
        // record not yet shared.
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let b = reg_b.create("s3", BrainScope::Global, None).await.unwrap();
        let mut newer_local = base.clone();
        newer_local.body = "local edit the human rejected in git".into();
        newer_local.updated_at = base.updated_at + chrono::Duration::days(1);
        b.apply(Op::Learn, actor(), None, newer_local, Utc::now())
            .await
            .unwrap();
        let local_only = record("s3", "not yet shared", &["local"]);
        b.apply(Op::Learn, actor(), None, local_only.clone(), Utc::now())
            .await
            .unwrap();

        // Merge would keep the newer local edit; reconcile must not.
        let rep = import_brain(&b, out.path(), ImportMode::Reconcile, actor())
            .await
            .unwrap();
        assert_eq!(rep.updated, 1);
        assert_eq!(b.get(base.id).await.unwrap().unwrap().body, "body");
        // Local-only record survives (Replace would have tombstoned it).
        assert!(!b.get(local_only.id).await.unwrap().unwrap().tombstone);
    }

    /// §11.2 / review follow-up: host-local telemetry (utility, verification
    /// recency, access counts) is not shared knowledge. A repo export zeroes it
    /// in the checked-in files, and a repo reconcile preserves the importing
    /// host's own signal rather than clobbering it with those zeros.
    #[tokio::test]
    async fn repo_export_strips_telemetry_and_reconcile_preserves_local() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        // Host A learns a record and accrues telemetry on it.
        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let a = reg_a.create("kb", BrainScope::Global, None).await.unwrap();
        let mut r = record("kb", "shared truth", &["x"]);
        r.utility = 0.75;
        r.access_count = 9;
        r.last_verified_at = Some(Utc::now());
        a.apply(Op::Learn, actor(), None, r.clone(), Utc::now())
            .await
            .unwrap();
        assert_eq!(
            a.get(r.id).await.unwrap().unwrap().utility,
            0.75,
            "store keeps telemetry"
        );

        // Repo export: the checked-in file must carry zeroed telemetry.
        export_brain(
            &a,
            out.path(),
            &ExportOptions {
                audience: Audience::Repo,
                layout: Layout::Split,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let stored: Record = serde_json::from_slice(
            &std::fs::read(out.path().join(format!("records/{}.json", r.id))).unwrap(),
        )
        .unwrap();
        assert_eq!(stored.utility, 0.0, "utility stripped on repo export");
        assert_eq!(stored.access_count, 0, "access_count stripped");
        assert!(
            stored.last_verified_at.is_none(),
            "last_verified_at stripped"
        );
        assert_eq!(stored.body, "body", "knowledge fields intact");

        // Host B holds the same record id with its OWN telemetry and an older
        // body. Reconcile: file wins on knowledge; B keeps its telemetry.
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let b = reg_b.create("kb", BrainScope::Global, None).await.unwrap();
        let mut local = r.clone();
        local.body = "B's older body".into();
        local.utility = 0.5;
        local.access_count = 3;
        b.apply(Op::Learn, actor(), None, local, Utc::now())
            .await
            .unwrap();

        import_brain(&b, out.path(), ImportMode::Reconcile, actor())
            .await
            .unwrap();

        let got = b.get(r.id).await.unwrap().unwrap();
        assert_eq!(
            got.body, "body",
            "knowledge (body) taken from the checked-in file"
        );
        assert_eq!(
            got.utility, 0.5,
            "local utility preserved, not clobbered to 0"
        );
        assert_eq!(got.access_count, 3, "local access_count preserved");
        assert!(
            got.last_verified_at.is_none(),
            "verification recency cleared: the imported body was never verified on this host"
        );
    }
}
