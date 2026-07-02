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
use crate::store::{Snapshot, Version};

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
    pub exported_at: DateTime<Utc>,
    pub host: String,
}

pub struct ExportOptions {
    pub audience: Audience,
    pub tier: TierFilter,
    pub host: String,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            audience: Audience::Host,
            tier: TierFilter::All,
            host: "unknown".into(),
        }
    }
}

/// Export a brain into `out_dir` (§11.2 layout): manifest.json,
/// records.jsonl (live), tombstones.jsonl, journal/ (copied segments),
/// markdown/ (per-topic human audit view).
pub async fn export_brain(brain: &Brain, out_dir: &Path, opts: &ExportOptions) -> Result<ExportManifest> {
    fs::create_dir_all(out_dir)?;
    // A reused out_dir must not keep a previous export's artifacts: a repo
    // export over an old host export would leave full-fidelity journal
    // segments behind the §11.2 privacy boundary.
    for f in ["manifest.json", "records.jsonl", "tombstones.jsonl"] {
        let p = out_dir.join(f);
        if p.exists() {
            fs::remove_file(&p)?;
        }
    }
    for d in ["journal", "markdown"] {
        let p = out_dir.join(d);
        if p.exists() {
            fs::remove_dir_all(&p)?;
        }
    }
    let snap = brain.snapshot().await?;
    let all = snap.scan().await?;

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

    write_jsonl(&out_dir.join("records.jsonl"), &live)?;
    write_jsonl(&out_dir.join("tombstones.jsonl"), &tombstones)?;

    // Journal segments: complete history rides along (host audience only —
    // journals carry full record states, so the repo filter applies).
    if opts.audience == Audience::Host {
        let jdir = out_dir.join("journal");
        fs::create_dir_all(&jdir)?;
        for entry in fs::read_dir(brain.journal_dir())? {
            let p = entry?.path();
            if p.extension().is_some_and(|x| x == "jsonl") {
                fs::copy(&p, jdir.join(p.file_name().unwrap()))?;
            }
        }
    }

    write_markdown(&out_dir.join("markdown"), &live)?;

    let (seq, hash) = brain.journal_head().await;
    let manifest = ExportManifest {
        schema_version: 1,
        brain: brain.name.clone(),
        scope: format!("{:?}", brain.config.scope).to_lowercase(),
        record_count: live.len(),
        tombstone_count: tombstones.len(),
        encoder: brain.config.encoder.clone(),
        journal_head_seq: seq,
        journal_head_hash: hash,
        audience: opts.audience,
        exported_at: Utc::now(),
        host: opts.host.clone(),
    };
    fs::write(
        out_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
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

/// Human audit surface (§11.2): one file per top-level topic, INDEX.md TOC.
fn write_markdown(dir: &Path, live: &[Record]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut by_topic: BTreeMap<String, Vec<&Record>> = BTreeMap::new();
    for r in live {
        let key = r
            .topics
            .first()
            .map(|t| t.replace('/', "-"))
            .unwrap_or_else(|| "untagged".into());
        by_topic.entry(key).or_default().push(r);
    }

    let mut index = String::from("# Export index\n\n| Topic file | Records |\n|---|---|\n");
    for (topic, records) in &by_topic {
        index.push_str(&format!("| [{topic}.md]({topic}.md) | {} |\n", records.len()));
        let mut md = format!("# {topic}\n");
        for r in records {
            md.push_str(&format!(
                "\n## {}\n\n- id: `{}` · kind: `{:?}` · tier: `{:?}` · confidence: {:.2}{}\n",
                r.title,
                r.id,
                r.kind,
                r.tier,
                r.confidence,
                if r.needs_evidence { " · **needs evidence**" } else { "" },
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
    let manifest: ExportManifest =
        serde_json::from_slice(&fs::read(export_dir.join("manifest.json"))?)?;
    let mut incoming = read_jsonl(&export_dir.join("records.jsonl"))?;
    incoming.extend(read_jsonl(&export_dir.join("tombstones.jsonl"))?);

    let mut report = ImportReport::default();
    let snap = brain.snapshot().await?;
    let now = Utc::now();
    let reason = Some(format!(
        "import from {} export (journal head {})",
        manifest.host, manifest.journal_head_seq
    ));

    if mode == ImportMode::Replace {
        // Wipe and rebuild: journal a purge... v0 keeps it simple by
        // tombstoning everything absent from the export.
        let existing = snap.scan().await?;
        for r in existing {
            if !incoming.iter().any(|i| i.id == r.id) && !r.tombstone {
                let mut dead = r.clone();
                dead.tombstone = true;
                dead.updated_at = now;
                brain
                    .apply(Op::Forget, actor.clone(), reason.clone(), dead, now)
                    .await?;
                report.tombstoned += 1;
            }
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
                // Tombstones win over live (a forget anywhere is a forget
                // everywhere); otherwise newer updated_at wins.
                let incoming_wins = (r.tombstone && !local.tombstone)
                    || ((r.tombstone || !local.tombstone) && r.updated_at > local.updated_at);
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

/// Result type re-export for callers matching on version bumps.
pub type ImportVersion = Version;

#[allow(unused)]
fn _assert_error_variants(e: BrainError) {
    // Compile-time reminder that import errors surface as BrainError.
    let _ = e;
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
        let a = reg_a.create("perf", BrainScope::Global, None).await.unwrap();
        let r1 = record("perf", "one", &["rust/async"]);
        let mut r2 = record("perf", "two", &["db/lancedb"]);
        r2.tombstone = true;
        a.apply(Op::Learn, actor(), None, r1.clone(), Utc::now()).await.unwrap();
        a.apply(Op::Learn, actor(), None, r2.clone(), Utc::now()).await.unwrap();

        let manifest = export_brain(&a, out.path(), &ExportOptions::default()).await.unwrap();
        assert_eq!(manifest.record_count, 1);
        assert_eq!(manifest.tombstone_count, 1);
        assert!(out.path().join("markdown/INDEX.md").is_file());
        assert!(out.path().join("journal").is_dir());

        // Import on host B (M3 exit shape): state matches.
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let b = reg_b.create("perf", BrainScope::Global, None).await.unwrap();
        let rep = import_brain(&b, out.path(), ImportMode::Merge, actor()).await.unwrap();
        assert_eq!(rep.added, 2);

        let live_a: Vec<_> = a.snapshot().await.unwrap().scan().await.unwrap();
        let live_b: Vec<_> = b.snapshot().await.unwrap().scan().await.unwrap();
        assert_eq!(live_a, live_b);

        // Idempotent: second import is a no-op.
        let rep2 = import_brain(&b, out.path(), ImportMode::Merge, actor()).await.unwrap();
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
        a.apply(Op::Learn, actor(), None, record("perf", "one", &["t"]), Utc::now())
            .await
            .unwrap();

        export_brain(&a, out.path(), &ExportOptions::default()).await.unwrap();
        assert!(out.path().join("journal").is_dir());

        export_brain(
            &a,
            out.path(),
            &ExportOptions { audience: Audience::Repo, ..Default::default() },
        )
        .await
        .unwrap();
        assert!(!out.path().join("journal").exists(), "stale host journal survived");
    }

    #[tokio::test]
    async fn merge_conflicts_newer_wins_tombstones_win() {
        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();

        let reg_a = BrainRegistry::open(root_a.path()).await.unwrap();
        let reg_b = BrainRegistry::open(root_b.path()).await.unwrap();
        let a = reg_a.create("perf", BrainScope::Global, None).await.unwrap();
        let b = reg_b.create("perf", BrainScope::Global, None).await.unwrap();

        let base = record("perf", "shared", &[]);
        a.apply(Op::Learn, actor(), None, base.clone(), Utc::now()).await.unwrap();
        // B has an older copy…
        let mut older = base.clone();
        older.body = "older local edit".into();
        older.updated_at = base.updated_at - chrono::Duration::days(1);
        b.apply(Op::Learn, actor(), None, older, Utc::now()).await.unwrap();
        // …and A's copy was freshly edited.
        let mut newer = base.clone();
        newer.body = "newer remote edit".into();
        newer.updated_at = base.updated_at + chrono::Duration::days(1);
        a.apply(Op::Relearn, actor(), None, newer.clone(), Utc::now()).await.unwrap();

        export_brain(&a, out.path(), &ExportOptions::default()).await.unwrap();
        let rep = import_brain(&b, out.path(), ImportMode::Merge, actor()).await.unwrap();
        assert_eq!(rep.updated, 1);
        assert_eq!(b.get(base.id).await.unwrap().unwrap().body, "newer remote edit");

        // Tombstone on A wins over B's live record even if B's is newer.
        let mut dead = newer.clone();
        dead.tombstone = true;
        dead.updated_at = newer.updated_at - chrono::Duration::hours(1);
        a.apply(Op::Forget, actor(), None, dead, Utc::now()).await.unwrap();
        let out2 = tempfile::tempdir().unwrap();
        export_brain(&a, out2.path(), &ExportOptions::default()).await.unwrap();
        import_brain(&b, out2.path(), ImportMode::Merge, actor()).await.unwrap();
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
        brain.apply(Op::Learn, actor(), None, public.clone(), Utc::now()).await.unwrap();
        brain.apply(Op::Learn, actor(), None, private.clone(), Utc::now()).await.unwrap();

        let manifest = export_brain(
            &brain,
            out.path(),
            &ExportOptions { audience: Audience::Repo, ..Default::default() },
        )
        .await
        .unwrap();
        assert_eq!(manifest.record_count, 1, "transcript-derived record must be excluded");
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
        brain.apply(Op::Learn, actor(), None, seed.clone(), Utc::now()).await.unwrap();
        brain.apply(Op::Learn, actor(), None, learned, Utc::now()).await.unwrap();

        let manifest = export_brain(
            &brain,
            out.path(),
            &ExportOptions { tier: TierFilter::SeedOnly, ..Default::default() },
        )
        .await
        .unwrap();
        assert_eq!(manifest.record_count, 1);
        assert_eq!(read_jsonl(&out.path().join("records.jsonl")).unwrap()[0].id, seed.id);
    }
}
