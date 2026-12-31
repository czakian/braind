//! The record: braind's unit of knowledge (§3.2), and the kind system that
//! makes types behavioral contracts rather than labels (§3.3).

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::error::BrainError;

/// Record identifier: a ULID — sortable, host-unique (§3.2).
pub type RecordId = ulid::Ulid;

/// Brain name (registry key). Free-form slug for global brains,
/// `project--<slug>-<hash8>` / `plan--<id>` for scoped ones (§3.1).
pub type BrainId = String;

/// Cross-brain record reference: `brain:record_id` (§3.3 links).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RecordRef {
    pub brain: BrainId,
    pub record: RecordId,
}

impl fmt::Display for RecordRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.brain, self.record)
    }
}

impl FromStr for RecordRef {
    type Err = BrainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Brain ids may contain `-` but never `:`; the record id is the
        // final `:`-separated segment.
        let (brain, record) = s
            .rsplit_once(':')
            .ok_or_else(|| BrainError::InvalidRecordRef(s.to_string()))?;
        if brain.is_empty() {
            return Err(BrainError::InvalidRecordRef(s.to_string()));
        }
        let record = RecordId::from_string(record)
            .map_err(|_| BrainError::InvalidRecordRef(s.to_string()))?;
        Ok(Self {
            brain: brain.to_string(),
            record,
        })
    }
}

impl TryFrom<String> for RecordRef {
    type Error = BrainError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<RecordRef> for String {
    fn from(r: RecordRef) -> String {
        r.to_string()
    }
}

/// What a record *is* — each kind is a behavioral contract (§3.3): what it
/// asserts, the evidence it owes, how confidence decays, how lifecycle
/// treats it. The contract lives in [`Kind::semantics`]; there is exactly
/// one source of truth for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A verifiable property of the world or codebase.
    Fact,
    /// How to do something, reproducibly.
    Procedure,
    /// A non-obvious conclusion plus the reasoning.
    Insight,
    /// A choice made and why. Decisions don't decay; they get superseded.
    Decision,
    /// A measured quantity at a point in time. Timestamped, never "stale".
    Metric,
    /// What happened. Compacted into insight/procedure by synthesize.
    Episode,
    /// Undistilled corpus material (a chunked document). Always flagged raw.
    Source,
    /// How an *agent* should perform a task — an executable playbook (§10).
    Skill,
    /// A role an agent assumes — mandate, constraints, focus (§10.2).
    Persona,
    /// A SQL descriptor (DESIGN-v1 §8.3): the body describes data in prose
    /// (that is what embeds); the record's typed `query` runs at assembly
    /// and its bounded result is inlined. The query is its own grounding.
    View,
}

/// The per-kind contract from the §3.3 type table.
#[derive(Debug, Clone, PartialEq)]
pub struct KindSemantics {
    /// Passive confidence decay half-life. Always `None` since the
    /// 2026-12-11 owner decision (IMPROVEMENT-MILESTONES §6 Q3):
    /// no time-based forgetting/fading for any kind. Kept as a field
    /// so the no-decay contract is explicit in the type table.
    pub decay_half_life: Option<Duration>,
    /// Eligible for prune candidacy when unused (tier permitting, §12.7).
    /// `false` for kinds retired only by supersession (decision, skill, persona).
    pub auto_prunable: bool,
    /// Evidence types that satisfy this kind's contract (any one suffices).
    /// Empty = no specific contract (source inherits its origin's staleness).
    pub evidence_contract: &'static [EvidenceType],
    /// TTL after which episodes queue for compaction (episode only).
    pub compaction_ttl: Option<Duration>,
    /// Results must be flagged raw/undistilled (source only).
    pub flagged_raw: bool,
}

impl Kind {
    /// The §3.3 type table, as code. Ranking (§5.3), lifecycle (§12.3), and
    /// skill classification all read from here.
    pub fn semantics(self) -> KindSemantics {
        let days = Duration::days;
        match self {
            Kind::Fact => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                evidence_contract: &[
                    EvidenceType::File,
                    EvidenceType::Url,
                    EvidenceType::Command,
                    EvidenceType::Record,
                    EvidenceType::Proof,
                ],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Procedure => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                evidence_contract: &[EvidenceType::Command],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Insight => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                // A summary is grounded in the snippets it distills (§8.5).
                evidence_contract: &[
                    EvidenceType::File,
                    EvidenceType::Url,
                    EvidenceType::Command,
                    EvidenceType::Record,
                    EvidenceType::Proof,
                ],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Decision => KindSemantics {
                decay_half_life: None,
                auto_prunable: false,
                evidence_contract: &[
                    EvidenceType::File,
                    EvidenceType::Url,
                    EvidenceType::Record,
                    EvidenceType::Proof,
                ],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Metric => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                evidence_contract: &[EvidenceType::Command, EvidenceType::Url],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Episode => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                evidence_contract: &[
                    EvidenceType::File,
                    EvidenceType::Url,
                    EvidenceType::Command,
                    EvidenceType::Record,
                    EvidenceType::Proof,
                ],
                compaction_ttl: Some(days(30)),
                flagged_raw: false,
            },
            Kind::Source => KindSemantics {
                decay_half_life: None,
                auto_prunable: true,
                evidence_contract: &[],
                compaction_ttl: None,
                flagged_raw: true,
            },
            Kind::Skill => KindSemantics {
                decay_half_life: None,
                auto_prunable: false,
                evidence_contract: &[EvidenceType::Command],
                compaction_ttl: None,
                flagged_raw: false,
            },
            Kind::Persona => KindSemantics {
                decay_half_life: None,
                auto_prunable: false,
                evidence_contract: &[],
                compaction_ttl: None,
                flagged_raw: false,
            },
            // A view answers live: nothing it says can go stale, and the
            // query it carries is what grounds it.
            Kind::View => KindSemantics {
                decay_half_life: None,
                auto_prunable: false,
                evidence_contract: &[],
                compaction_ttl: None,
                flagged_raw: false,
            },
        }
    }

    /// Whether `evidence` satisfies this kind's contract. A violation does
    /// not reject the write — the record lands at reduced confidence with
    /// `needs_evidence: true` (§3.3).
    pub fn evidence_satisfied(self, evidence: &[Evidence]) -> bool {
        let contract = self.semantics().evidence_contract;
        contract.is_empty() || evidence.iter().any(|e| contract.contains(&e.etype))
    }
}

/// Storage tier (§12.7): seed corpus is never pruned; learned ages out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Seed,
    #[default]
    Learned,
}

impl Tier {
    /// Tier inheritance (§12.7): merged/synthesized records inherit the
    /// *strongest* tier of their inputs, so hygiene can reorganize the seed
    /// corpus but never launder it into prunable space.
    pub fn strongest(tiers: impl IntoIterator<Item = Tier>) -> Tier {
        tiers
            .into_iter()
            .fold(Tier::Learned, |acc, t| match (acc, t) {
                (Tier::Seed, _) | (_, Tier::Seed) => Tier::Seed,
                _ => Tier::Learned,
            })
    }

    pub fn prunable(self) -> bool {
        matches!(self, Tier::Learned)
    }
}

// What grounds a record (§3.2). Consumed by re-ground (§12.3). Derives
// its JSON Schema so the wire tools advertise exactly the shape they
// accept; unknown keys refuse loudly (§1).
/// Grounding for a record; unknown keys refuse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(rename = "type")]
    pub etype: EvidenceType,
    /// `path@sha`, `<rel-manifest.toml>#<Theorem>@<sha>` (`type: "proof"`, >=6 hex chars), command line, URL, `notebooklm://…`, or brain pointer.
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Expected outcome (command evidence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    // §13.2 provenance gate: true once this command evidence was written
    // or confirmed by an *interactive* session (actor.job = None). Only
    // blessed commands are eligible for unattended sandbox re-runs;
    // job-written commands verify passively until a human blesses them.
    // Server-maintained — client-supplied values are overwritten.
    /// Server-set: human-confirmed command evidence.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interactive_ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceType {
    File,
    Command,
    Url,
    // Grounded corpus source (§12.5). Re-ground verifies the underlying
    // URL first and falls back to the notebook ref.
    /// Notebook source (URL re-verified first).
    Notebook,
    // Session-transcript provenance (hooks §10.1, dream §12.6). Records
    // carrying it are host-only by default in repo exports (§11.2).
    /// Transcript provenance (host-only in exports).
    Transcript,
    // A pointer into a brain (DESIGN-v1 §8.5): a record, a chunk range
    // (`brain:entity#40-88`), or a row. Must resolve at write time.
    /// Brain pointer; must resolve.
    Record,
    // A formal verification receipt pointer (`<rel-manifest.toml>#<Theorem>@<hex>=6`).
    /// Formal proof receipt (`<rel-manifest>#<Theorem>@<hex>=6`).
    Proof,
}

impl EvidenceType {
    /// The wire name (the serde `snake_case` form).
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceType::File => "file",
            EvidenceType::Command => "command",
            EvidenceType::Url => "url",
            EvidenceType::Notebook => "notebook",
            EvidenceType::Transcript => "transcript",
            EvidenceType::Record => "record",
            EvidenceType::Proof => "proof",
        }
    }
}

/// Typed dependency edge to another fragment, possibly in another brain
/// (§3.3). Weak reference, resolved at read time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub rel: LinkRel,
    pub to: RecordRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Closed edge vocabulary (§3.3) — closed for the same reason `Kind` is:
/// edges drive behavior, so they must mean the same thing everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkRel {
    /// Using/understanding this fragment presupposes that one.
    Requires,
    /// This config/procedure yields that data/artifact.
    Produces,
    /// Composition into a larger unit.
    PartOf,
    /// Weak association worth a hop.
    SeeAlso,
    /// Open, unresolved conflict — queued for dream/re-ground to adjudicate.
    Contradicts,
}

/// Where a record came from (§3.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Origin {
    pub host: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Set when written by a maintenance job (`"dream"`, `"seed:research"`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
}

/// The unit of knowledge (§3.2). One Lance row + one journal entry per
/// mutation. Vector columns live storage-side and are recomputable — they
/// are deliberately not part of this struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: RecordId,
    pub brain: BrainId,
    pub kind: Kind,
    pub title: String,
    /// The knowledge itself, markdown.
    pub body: String,
    /// Controlled taxonomy paths (§3.3), e.g. `rust/async/channels`.
    #[serde(default)]
    pub topics: Vec<String>,
    /// Free-form; recurring tags graduate into topics (§3.3).
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    /// Typed dependency edges, cross-brain (§3.3).
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub tier: Tier,
    /// 0..1; decays per kind, restored by verification (§3.3, §12.3).
    pub confidence: f32,
    /// 0..1; feedback-derived EWMA — did this record actually help? (§5.3).
    #[serde(default)]
    pub utility: f32,
    /// Set when the kind's evidence contract was not met at write time (§3.3).
    #[serde(default)]
    pub needs_evidence: bool,
    /// Time discovered/learned.
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Last re-ground pass that confirmed the evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<DateTime<Utc>>,
    /// Last think() hit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accessed_at: Option<DateTime<Utc>>,
    /// Total think() hits; full history lives in the access log (§11.1).
    #[serde(default)]
    pub access_count: u64,
    /// Relearn chains (§3.2): this record replaces that one…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<RecordId>,
    /// …and was itself replaced by that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<RecordId>,
    /// forget() sets true; the row stays for audit until purged (§9).
    #[serde(default)]
    pub tombstone: bool,
    pub origin: Origin,
}

impl Record {
    /// A new record with contract enforcement baked in: violating the
    /// kind's evidence contract lands at reduced confidence with
    /// `needs_evidence: true` instead of being rejected (§3.3).
    // The learn-tool surface (§9) has exactly these parameters; a builder
    // would just rename them.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        brain: impl Into<BrainId>,
        kind: Kind,
        title: impl Into<String>,
        body: impl Into<String>,
        evidence: Vec<Evidence>,
        confidence: f32,
        origin: Origin,
        now: DateTime<Utc>,
    ) -> Self {
        let needs_evidence = !kind.evidence_satisfied(&evidence);
        let confidence = if needs_evidence {
            confidence.min(0.5)
        } else {
            confidence
        };
        Self {
            id: RecordId::new(),
            brain: brain.into(),
            kind,
            title: title.into(),
            body: body.into(),
            topics: Vec::new(),
            tags: Vec::new(),
            evidence,
            links: Vec::new(),
            tier: Tier::default(),
            confidence: if confidence.is_finite() {
                confidence.clamp(0.0, 1.0)
            } else {
                0.0
            },
            utility: 0.0,
            needs_evidence,
            created_at: now,
            updated_at: now,
            last_verified_at: None,
            last_accessed_at: None,
            access_count: 0,
            supersedes: None,
            superseded_by: None,
            tombstone: false,
            origin,
        }
    }

    /// Conversation-derived? Drives the §11.2 export privacy boundary.
    pub fn transcript_derived(&self) -> bool {
        self.evidence
            .iter()
            .any(|e| e.etype == EvidenceType::Transcript)
    }

    /// Effective confidence. Time-based decay is OFF (2026-12-11 owner
    /// decision, §6 Q3): every kind's `decay_half_life` is `None`, so
    /// this returns the asserted `confidence` at any `now`. The
    /// half-life branch remains only as the explicit no-decay seam.
    pub fn effective_confidence(&self, now: DateTime<Utc>) -> f32 {
        let Some(half_life) = self.kind.semantics().decay_half_life else {
            return self.confidence;
        };
        let anchor = self.last_verified_at.unwrap_or(self.updated_at);
        let elapsed = now.signed_duration_since(anchor);
        if elapsed <= Duration::zero() {
            return self.confidence;
        }
        let half_lives = elapsed.num_seconds() as f64 / half_life.num_seconds() as f64;
        (self.confidence as f64 * 0.5f64.powf(half_lives)) as f32
    }

    pub fn reference(&self) -> RecordRef {
        RecordRef {
            brain: self.brain.clone(),
            record: self.id,
        }
    }

    /// Re-evaluate the `needs_evidence` flag for the current (kind, tier,
    /// evidence). The single source of truth after any write path that can
    /// change tier or evidence — call it once tier is settled.
    ///
    /// Seed-tier records are exempt (§12.7): the seed corpus is the system's
    /// own authoritative playbooks, not pending-grounding knowledge. A
    /// `kind=skill` playbook whose contract expects a command has no command
    /// to cite — flagging it `needs_evidence` puts a permanent false flag on
    /// every playbook the agent reads, which trains the agent to ignore the
    /// flag exactly where it carries real signal on learned records.
    pub fn refresh_needs_evidence(&mut self) {
        self.needs_evidence =
            self.tier != Tier::Seed && !self.kind.evidence_satisfied(&self.evidence);
    }

    /// Zero the host-local usage/verification telemetry (§11.2): `utility`,
    /// verification recency, and access counters are per-host signal, not
    /// shared knowledge. Applied to repo-audience exports so the checked-in
    /// files carry only knowledge — they never diff or conflict on another
    /// host's usage, and a reconcile preserves each host's own signal.
    pub fn strip_host_telemetry(&mut self) {
        self.utility = 0.0;
        self.last_verified_at = None;
        self.last_accessed_at = None;
        self.access_count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin() -> Origin {
        Origin {
            host: "devbox-1".into(),
            agent: "test".into(),
            session: None,
            job: None,
        }
    }

    fn file_evidence() -> Evidence {
        Evidence {
            etype: EvidenceType::File,
            reference: "bench/fanin.rs@9f3c2e1".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }
    }

    #[test]
    fn record_serde_round_trip() {
        let now = Utc::now();
        let mut r = Record::new(
            "perf",
            Kind::Insight,
            "tokio mpsc beats crossbeam for our fan-in shape",
            "…markdown…",
            vec![file_evidence()],
            0.9,
            origin(),
            now,
        );
        r.topics = vec!["rust/async/channels".into()];
        r.links = vec![Link {
            rel: LinkRel::Requires,
            to: RecordRef {
                brain: "perfetto".into(),
                record: RecordId::new(),
            },
            note: Some("the trace config that enables these tables".into()),
        }];

        let json = serde_json::to_string_pretty(&r).unwrap();
        let back: Record = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    #[test]
    fn record_ref_parses_and_displays() {
        // Note: ULIDs are Crockford base32 — I, L, O, U are not in the alphabet.
        let id = RecordId::new();
        let r: RecordRef = format!("perfetto:{id}").parse().unwrap();
        assert_eq!(r.brain, "perfetto");
        assert_eq!(r.record, id);
        assert_eq!(r.to_string(), format!("perfetto:{id}"));
        // Brain slugs may contain separators; only the last `:` splits.
        let p: RecordRef = format!("project--braind-a1b2c3d4:{id}").parse().unwrap();
        assert_eq!(p.brain, "project--braind-a1b2c3d4");
        assert!("no-record-id".parse::<RecordRef>().is_err());
        assert!(format!(":{id}").parse::<RecordRef>().is_err());
        assert!("perfetto:not-a-ulid".parse::<RecordRef>().is_err());
    }

    #[test]
    fn evidence_contract_violation_flags_needs_evidence() {
        let now = Utc::now();
        // A procedure owes command evidence; a URL alone doesn't satisfy it.
        let r = Record::new(
            "toolbox",
            Kind::Procedure,
            "release procedure",
            "run the thing",
            vec![Evidence {
                etype: EvidenceType::Url,
                reference: "https://example.com".into(),
                note: None,
                expect: None,
                interactive_ok: false,
            }],
            0.9,
            origin(),
            now,
        );
        assert!(r.needs_evidence);
        assert!(r.confidence <= 0.5);

        let ok = Record::new(
            "toolbox",
            Kind::Procedure,
            "release procedure",
            "run the thing",
            vec![Evidence {
                etype: EvidenceType::Command,
                reference: "cargo release".into(),
                note: None,
                expect: Some("exit 0".into()),
                interactive_ok: false,
            }],
            0.9,
            origin(),
            now,
        );
        assert!(!ok.needs_evidence);
        assert_eq!(ok.confidence, 0.9);
    }

    #[test]
    fn no_kind_decays_with_time() {
        // 2026-12-11 owner decision: forgetting/decay OFF for all kinds.
        let now = Utc::now();
        for later in [now + Duration::days(90), now + Duration::days(3650)] {
            let mut fact = Record::new(
                "perf",
                Kind::Fact,
                "f",
                "b",
                vec![file_evidence()],
                0.8,
                origin(),
                now,
            );
            fact.last_verified_at = Some(now);
            assert_eq!(fact.effective_confidence(later), 0.8);

            let decision = Record::new(
                "perf",
                Kind::Decision,
                "d",
                "b",
                vec![file_evidence()],
                0.8,
                origin(),
                now,
            );
            assert_eq!(decision.effective_confidence(later), 0.8);
        }
        // Every kind carries no decay half-life.
        for k in [
            Kind::Fact,
            Kind::Procedure,
            Kind::Insight,
            Kind::Decision,
            Kind::Metric,
            Kind::Episode,
            Kind::Source,
            Kind::Skill,
            Kind::Persona,
            Kind::View,
        ] {
            assert!(k.semantics().decay_half_life.is_none(), "{k:?}");
        }
    }

    #[test]
    fn tier_inheritance_prefers_seed() {
        assert_eq!(
            Tier::strongest([Tier::Learned, Tier::Seed, Tier::Learned]),
            Tier::Seed
        );
        assert_eq!(
            Tier::strongest([Tier::Learned, Tier::Learned]),
            Tier::Learned
        );
        assert_eq!(Tier::strongest([]), Tier::Learned);
        assert!(!Tier::Seed.prunable());
    }

    #[test]
    fn kind_table_invariants() {
        // Kinds retired only by supersession are never auto-prunable.
        for k in [Kind::Decision, Kind::Skill, Kind::Persona, Kind::View] {
            assert!(!k.semantics().auto_prunable, "{k:?}");
            assert!(k.semantics().decay_half_life.is_none(), "{k:?}");
        }
        // Source is always flagged raw; nothing else is.
        assert!(Kind::Source.semantics().flagged_raw);
        for k in [
            Kind::Fact,
            Kind::Procedure,
            Kind::Insight,
            Kind::Decision,
            Kind::Metric,
            Kind::Episode,
            Kind::Skill,
            Kind::Persona,
            Kind::View,
        ] {
            assert!(!k.semantics().flagged_raw, "{k:?}");
        }
        // Only episodes have a compaction TTL.
        assert!(Kind::Episode.semantics().compaction_ttl.is_some());
    }

    #[test]
    fn proof_evidence_satisfies_expected_kinds_and_round_trips() {
        let proof = vec![Evidence {
            etype: EvidenceType::Proof,
            reference: "verification/verify.toml#Pkg.theorem_ok@abcdef123456".into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }];
        assert_eq!(EvidenceType::Proof.as_str(), "proof");
        assert_eq!(
            serde_json::to_string(&EvidenceType::Proof).unwrap(),
            "\"proof\""
        );
        assert_eq!(
            serde_json::from_str::<EvidenceType>("\"proof\"").unwrap(),
            EvidenceType::Proof
        );
        for k in [Kind::Fact, Kind::Insight, Kind::Decision, Kind::Episode] {
            assert!(k.evidence_satisfied(&proof), "{k:?} should accept proof");
        }
        for k in [Kind::Procedure, Kind::Metric, Kind::Skill] {
            assert!(
                !k.evidence_satisfied(&proof),
                "{k:?} should not accept proof alone"
            );
        }
    }
}
