//! The journal: audit trail and WAL (§11.1, §6).
//!
//! Every mutation appends one self-contained entry — full record state, not
//! a diff — *before* the store commit, fsync'd. The hash chain makes the log
//! tamper-evident; replay alone can rebuild a brain (vectors recompute).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{BrainError, Result};
use crate::record::{Record, RecordId};

/// Mutation operations (§11.1). `access` telemetry goes to a separate log
/// and never through this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Learn,
    Relearn,
    Forget,
    Purge,
    Merge,
    Compact,
    Import,
}

/// Who performed a mutation (§11.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Actor {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub agent: String,
    /// Set for maintenance jobs: `"dream"`, `"seed:research"`, `"prune"`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
}

/// One journal entry. Self-contained: carries the full record state after
/// the op, so the journal alone rebuilds the brain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Per-brain monotonic sequence.
    pub seq: u64,
    pub ts: DateTime<Utc>,
    pub op: Op,
    pub actor: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Full record state after the op.
    pub record: Record,
    pub prev_hash: String,
    pub hash: String,
}

impl Entry {
    /// Content hash over everything except `hash` itself. Stable because it
    /// hashes the canonical JSON of a fixed-field-order struct.
    fn content_hash(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Hashed<'a> {
            seq: u64,
            ts: &'a DateTime<Utc>,
            op: Op,
            actor: &'a Actor,
            reason: &'a Option<String>,
            record: &'a Record,
            prev_hash: &'a str,
        }
        let bytes = serde_json::to_vec(&Hashed {
            seq: self.seq,
            ts: &self.ts,
            op: self.op,
            actor: &self.actor,
            reason: &self.reason,
            record: &self.record,
            prev_hash: &self.prev_hash,
        })?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(format!("sha256:{:x}", hasher.finalize()))
    }

    fn verify(&self) -> Result<()> {
        if self.content_hash()? != self.hash {
            return Err(BrainError::HashChainBroken { seq: self.seq });
        }
        Ok(())
    }
}

/// Genesis value for the first entry's `prev_hash`.
const GENESIS: &str = "sha256:genesis";

/// File-backed journal for one brain: monthly JSONL segments under
/// `<brain dir>/journal/YYYY-MM.jsonl` (§11.1). Appends fsync before
/// returning — this is the WAL ordering guarantee of §6.
#[derive(Debug)]
pub struct Journal {
    dir: PathBuf,
    next_seq: u64,
    head_hash: String,
    /// Stem of the newest segment ever written (`YYYY-MM`). Appends never
    /// target a segment that sorts before it: replay reads segments in name
    /// order, so a clock regression across a month boundary would otherwise
    /// persist an out-of-order seq — a permanent `JournalCorrupt`.
    current_segment: Option<String>,
}

impl Journal {
    /// Open (creating if absent) the journal in `dir`, scanning existing
    /// segments to recover `next_seq` and the head hash — and verifying the
    /// chain on the way (startup repair surface, §6).
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::open_with_state(dir)?.0)
    }

    /// `open` plus the rebuilt logical record state, from one replay.
    /// `Brain::open` needs both; opening and then calling `rebuild()` would
    /// hash-verify the entire history twice per brain at startup.
    pub fn open_with_state(dir: impl AsRef<Path>) -> Result<(Self, BTreeMap<RecordId, Record>)> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        repair_torn_tail(&dir)?;
        let mut next_seq = 1u64;
        let mut head_hash = GENESIS.to_string();
        let mut count = 0u64;
        let mut state = BTreeMap::new();
        replay_dir(&dir, |entry| {
            count += 1;
            next_seq = entry.seq + 1;
            head_hash = entry.hash.clone();
            match entry.op {
                Op::Purge => {
                    state.remove(&entry.record.id);
                }
                _ => {
                    state.insert(entry.record.id, entry.record.clone());
                }
            }
            Ok(())
        })?;
        let current_segment = segment_files(&dir)?
            .last()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_string);
        tracing::debug!(segments_dir = %dir.display(), entries = count, "journal opened");
        Ok((
            Self {
                dir,
                next_seq,
                head_hash,
                current_segment,
            },
            state,
        ))
    }

    fn segment_path(&self, ts: &DateTime<Utc>) -> PathBuf {
        let mut stem = ts.format("%Y-%m").to_string();
        if let Some(cur) = &self.current_segment {
            if *cur > stem {
                stem = cur.clone();
            }
        }
        self.dir.join(format!("{stem}.jsonl"))
    }

    /// Append one mutation. Fsyncs before returning: once this returns Ok,
    /// the entry survives a crash, and the store commit may proceed (§6).
    pub fn append(
        &mut self,
        op: Op,
        actor: Actor,
        reason: Option<String>,
        record: Record,
        ts: DateTime<Utc>,
    ) -> Result<Entry> {
        let mut entries = self.append_batch(op, actor, reason, vec![record], ts)?;
        Ok(entries
            .pop()
            .expect("append_batch of one returns one entry"))
    }

    /// Append a batch as one write + one fsync. All-or-nothing on the error
    /// path: any failure truncates the segment back to its pre-batch length,
    /// so a failed batch never leaves a journaled prefix that open()-repair
    /// would materialize behind the caller's back. (A crash mid-write can
    /// still tear the tail; `repair_torn_tail` drops the unacked line, and
    /// any fully-flushed prefix of an unacked batch is repaired into the
    /// store by open() — acceptable, since every entry is individually
    /// valid; callers must not assume a failed batch left no trace after a
    /// simultaneous crash.)
    pub fn append_batch(
        &mut self,
        op: Op,
        actor: Actor,
        reason: Option<String>,
        records: Vec<Record>,
        ts: DateTime<Utc>,
    ) -> Result<Vec<Entry>> {
        let mut entries = Vec::with_capacity(records.len());
        let mut buf = Vec::new();
        let mut seq = self.next_seq;
        let mut prev = self.head_hash.clone();
        for record in records {
            let mut entry = Entry {
                seq,
                ts,
                op,
                actor: actor.clone(),
                reason: reason.clone(),
                record,
                prev_hash: prev.clone(),
                hash: String::new(),
            };
            entry.hash = entry.content_hash()?;
            buf.extend_from_slice(&serde_json::to_vec(&entry)?);
            buf.push(b'\n');
            seq = entry.seq + 1;
            prev = entry.hash.clone();
            entries.push(entry);
        }
        if entries.is_empty() {
            return Ok(entries);
        }

        let path = self.segment_path(&ts);
        let is_new = !path.exists();
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let orig_len = file.metadata()?.len();
        let write = (|| -> Result<()> {
            file.write_all(&buf)?;
            file.sync_data()?;
            Ok(())
        })();
        if let Err(e) = write {
            // Roll the segment back so the failed batch leaves no journaled
            // prefix (the caller was told nothing landed).
            let _ = file.set_len(orig_len);
            let _ = file.sync_data();
            return Err(e);
        }
        if is_new {
            // First entry of a new segment: the directory entry must be as
            // durable as the data, or a crash after the ack can lose the
            // whole acked segment (§6 WAL promise) — the store fsyncs its
            // dir on rename for the same reason.
            File::open(&self.dir)?.sync_all()?;
        }

        self.next_seq = seq;
        self.head_hash = prev;
        self.current_segment = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string);
        Ok(entries)
    }

    /// Stream every entry in order, verifying the hash chain and sequence
    /// continuity as it goes.
    pub fn replay(&self, f: impl FnMut(&Entry) -> Result<()>) -> Result<()> {
        replay_dir(&self.dir, f)
    }

    /// Rebuild logical brain state purely from the journal: the §11.1
    /// guarantee ("the journal alone can rebuild a brain") as a function.
    /// Purged records are absent; tombstoned records present with the flag.
    pub fn rebuild(&self) -> Result<BTreeMap<RecordId, Record>> {
        let mut state = BTreeMap::new();
        self.replay(|entry| {
            match entry.op {
                Op::Purge => {
                    state.remove(&entry.record.id);
                }
                _ => {
                    state.insert(entry.record.id, entry.record.clone());
                }
            }
            Ok(())
        })?;
        Ok(state)
    }

    /// `(next_seq, head_hash)` — the position a WAL-repair pass compares
    /// against the store's committed version on startup (§6).
    pub fn head(&self) -> (u64, &str) {
        (self.next_seq, &self.head_hash)
    }
}

fn segment_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "jsonl")
                && p.file_stem()
                    .and_then(|s| s.to_str())
                    // Strictly `YYYY-MM` stems — journal segments only, not
                    // access logs or stray files dropped into the directory.
                    .is_some_and(|s| {
                        s.len() == 7
                            && s.bytes().enumerate().all(|(i, b)| {
                                if i == 4 {
                                    b == b'-'
                                } else {
                                    b.is_ascii_digit()
                                }
                            })
                    })
        })
        .collect();
    files.sort();
    Ok(files)
}

/// Truncate a torn final line off the newest segment. A crash mid-append can
/// leave a partial JSON line at the tail; that write was never acked (the
/// ack requires the fsync after a complete write), so dropping it is the
/// correct WAL recovery — while a parse failure anywhere *else* stays fatal
/// in `replay_dir` (that is corruption of acked history, never repairable by
/// truncation). Without this, one power cut bricks the brain — and, via the
/// registry, the daemon — at the next open.
fn repair_torn_tail(dir: &Path) -> Result<()> {
    let Some(path) = segment_files(dir)?.pop() else {
        return Ok(());
    };
    let contents = fs::read(&path)?;
    let end = contents
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map(|i| i + 1)
        .unwrap_or(0);
    if end == 0 {
        return Ok(());
    }
    let start = contents[..end]
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if serde_json::from_slice::<Entry>(&contents[start..end]).is_ok() {
        return Ok(());
    }
    tracing::warn!(
        segment = %path.display(),
        dropped_bytes = end - start,
        "truncating torn (unacked) final journal line"
    );
    let file = OpenOptions::new().write(true).open(&path)?;
    file.set_len(start as u64)?;
    file.sync_data()?;
    Ok(())
}

/// Ordered, chain-verified replay over the segments in `dir`.
fn replay_dir(dir: &Path, mut f: impl FnMut(&Entry) -> Result<()>) -> Result<()> {
    let mut expect_seq = 1u64;
    let mut expect_prev = GENESIS.to_string();
    for path in segment_files(dir)? {
        let reader = BufReader::new(File::open(&path)?);
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let entry: Entry =
                serde_json::from_str(&line).map_err(|e| BrainError::JournalCorrupt {
                    seq: expect_seq,
                    detail: e.to_string(),
                })?;
            if entry.seq != expect_seq {
                return Err(BrainError::JournalCorrupt {
                    seq: expect_seq,
                    detail: format!("expected seq {expect_seq}, found {}", entry.seq),
                });
            }
            if entry.prev_hash != expect_prev {
                return Err(BrainError::HashChainBroken { seq: entry.seq });
            }
            entry.verify()?;
            expect_prev = entry.hash.clone();
            expect_seq += 1;
            f(&entry)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Evidence, EvidenceType, Kind, Origin, Record};

    fn record(brain: &str, title: &str) -> Record {
        Record::new(
            brain,
            Kind::Fact,
            title,
            "body",
            vec![Evidence {
                etype: EvidenceType::File,
                reference: "src/lib.rs@abc123".into(),
                note: None,
                expect: None,
                interactive_ok: false,
            }],
            0.9,
            Origin {
                host: "test".into(),
                agent: "test".into(),
                session: None,
                job: None,
            },
            Utc::now(),
        )
    }

    fn actor() -> Actor {
        Actor {
            host: "test".into(),
            session: None,
            agent: "test".into(),
            job: None,
        }
    }

    #[test]
    fn append_replay_rebuilds_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::open(dir.path()).unwrap();

        let r1 = record("perf", "one");
        let mut r2 = record("perf", "two");
        j.append(Op::Learn, actor(), None, r1.clone(), Utc::now())
            .unwrap();
        j.append(Op::Learn, actor(), None, r2.clone(), Utc::now())
            .unwrap();
        // Mutate r2 via relearn, then tombstone r1 via forget.
        r2.body = "corrected".into();
        j.append(
            Op::Relearn,
            actor(),
            Some("fix".into()),
            r2.clone(),
            Utc::now(),
        )
        .unwrap();
        let mut r1_gone = r1.clone();
        r1_gone.tombstone = true;
        j.append(Op::Forget, actor(), None, r1_gone.clone(), Utc::now())
            .unwrap();

        let state = j.rebuild().unwrap();
        assert_eq!(state.len(), 2);
        assert_eq!(state[&r2.id].body, "corrected");
        assert!(state[&r1.id].tombstone);
    }

    #[test]
    fn reopen_continues_sequence_and_chain() {
        let dir = tempfile::tempdir().unwrap();
        let head_before = {
            let mut j = Journal::open(dir.path()).unwrap();
            j.append(Op::Learn, actor(), None, record("perf", "a"), Utc::now())
                .unwrap();
            j.append(Op::Learn, actor(), None, record("perf", "b"), Utc::now())
                .unwrap();
            let (seq, hash) = j.head();
            (seq, hash.to_string())
        };

        let mut j = Journal::open(dir.path()).unwrap();
        assert_eq!(j.head().0, head_before.0);
        assert_eq!(j.head().1, head_before.1);
        j.append(Op::Learn, actor(), None, record("perf", "c"), Utc::now())
            .unwrap();
        assert_eq!(j.rebuild().unwrap().len(), 3);
    }

    #[test]
    fn tampering_breaks_the_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::open(dir.path()).unwrap();
        let e = j
            .append(Op::Learn, actor(), None, record("perf", "a"), Utc::now())
            .unwrap();
        j.append(Op::Learn, actor(), None, record("perf", "b"), Utc::now())
            .unwrap();

        // Tamper with the first entry's body on disk.
        let path = j.segment_path(&e.ts);
        let contents = fs::read_to_string(&path).unwrap();
        let tampered = contents.replacen("\"body\":\"body\"", "\"body\":\"evil\"", 1);
        assert_ne!(contents, tampered, "tamper target must exist");
        fs::write(&path, tampered).unwrap();

        let err = Journal::open(dir.path()).unwrap_err();
        assert!(
            matches!(err, BrainError::HashChainBroken { .. }),
            "got: {err:?}"
        );
    }

    #[test]
    fn purge_removes_from_rebuild_but_stays_in_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::open(dir.path()).unwrap();
        let r = record("perf", "secret");
        j.append(Op::Learn, actor(), None, r.clone(), Utc::now())
            .unwrap();
        j.append(
            Op::Purge,
            actor(),
            Some("hard forget".into()),
            r.clone(),
            Utc::now(),
        )
        .unwrap();

        let state = j.rebuild().unwrap();
        assert!(state.is_empty());
        // The audit trail retains both entries.
        let mut n = 0;
        j.replay(|_| {
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 2);
    }
}
