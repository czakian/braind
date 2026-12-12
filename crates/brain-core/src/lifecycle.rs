//! M10 lifecycle policy core: no time-based forgetting, and
//! consolidation drafts (new cited records, never mutated sources).
//!
//! Owner decision 2026-12-11 (IMPROVEMENT-MILESTONES §6, Q3/Q6):
//! "let's not forget information as time goes on (turn that off)".
//! Ratified policy: NO time-based forgetting/fading anywhere — no
//! graded MemoryBank-style decay, no window-driven fading of knowledge
//! as a default or opt-in daemon behaviour. This module enforces that
//! structurally: there is no graded/retention-score fading path to
//! enable. Explicit acts stay: tombstones via the `forget` verb,
//! shadow supersession, and attach-time retrieval windows (retrieval
//! scoping only; they never delete or fade stored knowledge).
//! Consolidation, if ever run, stays offline/explicit and
//! non-destructive — see [`plan_consolidation`]; no scheduler is built.

use std::collections::HashSet;

use crate::record::{Evidence, EvidenceType, Kind, Tier};

/// One current record considered by the forgetting policy.
///
/// `age_days`, `confidence` and `utility` are carried for reporting
/// only: they are never inputs to a fade decision (see module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleCandidate {
    pub id: String,
    pub kind: Kind,
    pub tier: Tier,
    pub confidence: f32,
    pub utility: f32,
    pub age_days: f64,
    /// Cited by evidence (`record` evidence) or referenced by a ledger row.
    pub cited_or_referenced: bool,
    /// This is the last current version of its entity.
    pub is_last_current: bool,
    pub tombstone: bool,
    pub superseded: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FadeDecision {
    pub id: String,
    /// Always `false`: time/age/significance never fades a record.
    pub faded: bool,
    /// Always `None`: there is no retention score; graded scoring was
    /// removed so it cannot be reached as a fading path.
    pub retention: Option<f32>,
    pub reason: &'static str,
}

/// Why a record is retained. Hard safety properties (cited/ledger-
/// referenced, seed tier, non-auto-prunable kinds, tombstoned and
/// superseded records) are reported explicitly; every other record is
/// retained because time-based forgetting is off.
fn retained_reason(c: &LifecycleCandidate) -> &'static str {
    if c.tombstone {
        "tombstoned"
    } else if c.superseded {
        "superseded"
    } else if c.cited_or_referenced {
        "cited_or_referenced"
    } else if !c.tier.prunable() {
        "seed_tier"
    } else if !c.kind.semantics().auto_prunable {
        "kind_not_auto_prunable"
    } else {
        "time_based_forgetting_disabled"
    }
}

/// Evaluate forgetting as *selection*: returns decisions, deletes
/// nothing, and fades nothing. Age, confidence and utility do not
/// influence the outcome — aged low-significance records are retained
/// exactly like fresh high-significance ones. Only explicit acts
/// (tombstone, supersession) change a record's visibility, and those
/// happen outside this function. Decisions sort by `id` for
/// determinism.
pub fn evaluate_forgetting(candidates: &[LifecycleCandidate]) -> Vec<FadeDecision> {
    let mut out: Vec<FadeDecision> = candidates
        .iter()
        .map(|c| FadeDecision {
            id: c.id.clone(),
            faded: false,
            retention: None,
            reason: retained_reason(c),
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// One source for a consolidation draft.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsolidationSource {
    /// `brain:entity` pointer spelling, cited via `record` evidence.
    pub pointer: String,
    pub title: String,
    pub body: String,
}

/// A consolidation draft: a *proposal* for one new derived record citing
/// every source. Nothing is persisted by constructing it and no source
/// is deleted or mutated; the caller (an offline, explicit job — no
/// in-daemon scheduler is built) persists it as a single ordinary
/// `learn`, atomic at record granularity, so a killed run leaves no
/// partial derived record.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsolidationDraft {
    pub title: String,
    pub body: String,
    pub evidence: Vec<Evidence>,
    pub source_pointers: Vec<String>,
    /// Sources since forgotten/tombstoned: labelled, not silently dangling.
    pub dangling_sources: Vec<String>,
}

pub fn plan_consolidation(
    title: impl Into<String>,
    sources: &[ConsolidationSource],
    forgotten: &HashSet<String>,
) -> Option<ConsolidationDraft> {
    if sources.is_empty() {
        return None;
    }
    let mut body = String::new();
    let mut evidence = Vec::with_capacity(sources.len());
    let mut pointers = Vec::with_capacity(sources.len());
    let mut dangling = Vec::new();
    for s in sources {
        if forgotten.contains(&s.pointer) {
            dangling.push(s.pointer.clone());
        }
        body.push_str(&format!("## {}\n{}\n\n", s.title, s.body));
        evidence.push(Evidence {
            etype: EvidenceType::Record,
            reference: s.pointer.clone(),
            note: None,
            expect: None,
            interactive_ok: false,
        });
        pointers.push(s.pointer.clone());
    }
    if !dangling.is_empty() {
        body.push_str(&format!(
            "> dangling sources (since forgotten): {}\n",
            dangling.join(", ")
        ));
    }
    Some(ConsolidationDraft {
        title: title.into(),
        body,
        evidence,
        source_pointers: pointers,
        dangling_sources: dangling,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, kind: Kind, conf: f32, util: f32, age: f64) -> LifecycleCandidate {
        LifecycleCandidate {
            id: id.into(),
            kind,
            tier: Tier::Learned,
            confidence: conf,
            utility: util,
            age_days: age,
            cited_or_referenced: false,
            is_last_current: true,
            tombstone: false,
            superseded: false,
        }
    }

    #[test]
    fn aged_low_significance_records_are_not_faded() {
        // The ratified invariant: age and low significance never fade.
        let cs = vec![
            cand("low", Kind::Episode, 0.1, 0.0, 90.0),
            cand("high", Kind::Episode, 0.95, 0.9, 1.0),
            cand("mid", Kind::Episode, 0.5, 0.5, 30.0),
            cand("ancient", Kind::Episode, 0.0, 0.0, 3650.0),
            cand("ancient-fact", Kind::Fact, 0.0, 0.0, 3650.0),
        ];
        let out = evaluate_forgetting(&cs);
        assert!(out.iter().all(|d| !d.faded), "{out:?}");
        assert!(out.iter().all(|d| d.retention.is_none()));
        // Deterministic id order.
        let ids: Vec<&str> = out.iter().map(|d| d.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn safety_never_fades_cited_last_current_or_protected() {
        let mut cited = cand("cited", Kind::Fact, 0.0, 0.0, 3650.0);
        cited.cited_or_referenced = true; // also last current
        let mut seed = cand("seed", Kind::Episode, 0.0, 0.0, 3650.0);
        seed.tier = Tier::Seed;
        let decision = cand("dec", Kind::Decision, 0.0, 0.0, 3650.0);
        let fact = cand("fact", Kind::Fact, 0.0, 0.0, 3650.0);
        let out = evaluate_forgetting(&[cited, seed, decision, fact]);
        assert!(out.iter().all(|d| !d.faded), "{out:?}");
        assert_eq!(
            out.iter().find(|d| d.id == "cited").unwrap().reason,
            "cited_or_referenced"
        );
        // Empty input and non-finite scores: no panic, no fade.
        assert!(evaluate_forgetting(&[]).is_empty());
        let nan = cand("nan", Kind::Episode, f32::NAN, f32::INFINITY, f64::NAN);
        let out = evaluate_forgetting(&[nan]);
        assert!(!out[0].faded && out[0].retention.is_none());
    }

    #[test]
    fn explicit_tombstone_and_supersession_still_reported_not_faded() {
        // Explicit acts stay, but they are not time-based fades: the
        // tombstone/supersession itself (via the forget verb / shadow
        // chain) is what retires the record, not this evaluator.
        let mut tomb = cand("tomb", Kind::Episode, 0.0, 0.0, 3650.0);
        tomb.tombstone = true;
        let mut sup = cand("sup", Kind::Fact, 0.0, 0.0, 3650.0);
        sup.superseded = true;
        let out = evaluate_forgetting(&[tomb, sup]);
        assert!(out.iter().all(|d| !d.faded), "{out:?}");
        assert_eq!(
            out.iter().find(|d| d.id == "tomb").unwrap().reason,
            "tombstoned"
        );
        assert_eq!(
            out.iter().find(|d| d.id == "sup").unwrap().reason,
            "superseded"
        );
    }

    #[test]
    fn consolidation_cites_every_source_and_labels_dangling() {
        let sources = vec![
            ConsolidationSource {
                pointer: "personal:01A".into(),
                title: "ep one".into(),
                body: "first".into(),
            },
            ConsolidationSource {
                pointer: "personal:01B".into(),
                title: "ep two".into(),
                body: "second".into(),
            },
        ];
        assert!(plan_consolidation("summary", &[], &HashSet::new()).is_none());
        let forgotten: HashSet<String> = ["personal:01B".to_string()].into_iter().collect();
        let draft = plan_consolidation("summary", &sources, &forgotten).unwrap();
        assert_eq!(draft.evidence.len(), 2);
        assert!(draft
            .evidence
            .iter()
            .all(|e| e.etype == EvidenceType::Record));
        assert_eq!(draft.source_pointers, vec!["personal:01A", "personal:01B"]);
        assert_eq!(draft.dangling_sources, vec!["personal:01B"]);
        assert!(draft.body.contains("dangling sources"));
        assert!(draft.body.contains("first") && draft.body.contains("second"));
    }

    #[test]
    fn long_run_replay_never_fades_with_age() {
        // Synthetic multi-week stream: 28 daily low-value episodes and
        // one cited fact, replayed at 28 days and at a long horizon.
        // Nothing fades at either horizon.
        for horizon in [28.0_f64, 365.0, 3650.0] {
            let mut cs: Vec<LifecycleCandidate> = (0..28)
                .map(|d| {
                    cand(
                        &format!("ep{d}"),
                        Kind::Episode,
                        0.2,
                        0.1,
                        horizon - d as f64,
                    )
                })
                .collect();
            let mut fact = cand("fact", Kind::Fact, 0.9, 0.8, horizon);
            fact.cited_or_referenced = true;
            cs.push(fact);
            let out = evaluate_forgetting(&cs);
            assert!(out.iter().all(|d| !d.faded), "horizon {horizon}: {out:?}");
        }
    }
}
