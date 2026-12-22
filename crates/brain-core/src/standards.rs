//! Data standards (DESIGN-v1 §8.4): the mechanical edge of "what goes
//! where", enforced at every write path alike (learn, relearn, corpus
//! import, migration) — loud refusals, as everywhere.
//!
//! - **Body cap** for non-`source` kinds: learned records stay
//!   paragraph-sized. Long material is ingested as a source and
//!   summarized, never pasted into a fact — which also stops state being
//!   smuggled into facts.
//! - **Evidence contracts** per kind: by default a violation *flags*
//!   (`needs_evidence`, reduced trust); `strict` turns it into a refusal.
//!   `/create-brain` and corpus import run strict; a session may store a
//!   hypothesis at low confidence.
//! - **Pointers must be well-formed**: `record` evidence parses as a
//!   pointer (the store resolves it); file evidence carries its content
//!   hash. What the daemon cannot verify — that the agent read and
//!   thought — the blueprint enforces by shape.

use crate::chunk::TokenCounter;
use crate::pointer::Pointer;
use crate::record::{Evidence, EvidenceType, Kind};

/// Non-source bodies above this refuse. Two chunks' worth: room for a
/// paragraph and a code block, not for a document.
pub const BODY_CAP_TOKENS: usize = 600;

/// Minimum hex digits after `@` in `path@sha` file evidence.
pub const MIN_HASH_HEX: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    /// An unmet evidence contract refuses instead of flagging.
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error("body is {tokens} tokens; {kind:?} records are capped at {cap} — ingest long material as a source and summarize it")]
    BodyTooLong {
        kind: Kind,
        tokens: usize,
        cap: usize,
    },
    #[error("evidence contract unmet for {kind:?}: expected one of {expected} (strict)")]
    EvidenceUnmet { kind: Kind, expected: String },
    #[error("evidence[{index}]: file evidence must be path@sha with at least {MIN_HASH_HEX} hex digits, got {reference:?}")]
    FileEvidenceUnhashed { index: usize, reference: String },
    #[error("evidence[{index}]: record evidence must be a pointer (brain:entity, brain:entity#a-b, brain:collection:key), got {reference:?}: {detail}")]
    RecordEvidenceInvalid {
        index: usize,
        reference: String,
        detail: String,
    },
    #[error("evidence[{index}]: proof evidence must be <rel-manifest.toml>#<Theorem>@<hex> with at least {MIN_HASH_HEX} hex digits, got {reference:?}: {detail}")]
    ProofEvidenceInvalid {
        index: usize,
        reference: String,
        detail: String,
    },
    #[error("evidence[{index}]: empty reference")]
    EmptyReference { index: usize },
}

/// The outcome of a passing check: what the write should record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// The kind's evidence contract is unmet (non-strict): the record
    /// lands flagged.
    pub needs_evidence: bool,
    /// Every `record` evidence entry as a parsed pointer, for the caller
    /// to RESOLVE against the store (existence, chunk range in bounds).
    pub record_pointers: Vec<(usize, Pointer)>,
}

fn contract_names(contract: &[EvidenceType]) -> String {
    contract
        .iter()
        .map(|t| t.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn hashed_file_ref(reference: &str) -> bool {
    match reference.rsplit_once('@') {
        Some((path, sha)) => {
            !path.is_empty()
                && sha.len() >= MIN_HASH_HEX
                && sha.chars().all(|c| c.is_ascii_hexdigit())
        }
        None => false,
    }
}

/// Validate an `EvidenceType::Proof` reference:
/// `<rel-manifest.toml>#<Theorem>@<hex>=6`.
pub fn validate_proof_ref(reference: &str) -> Result<(), String> {
    let Some((manifest_rel, rest)) = reference.split_once('#') else {
        return Err("missing '#' separating manifest path and theorem@sha".into());
    };
    if rest.contains('#') {
        return Err("expected exactly one '#'".into());
    }
    if manifest_rel.is_empty() {
        return Err("manifest path must not be empty".into());
    }
    if manifest_rel.starts_with('/') {
        return Err("manifest path must be relative (no leading '/')".into());
    }
    if manifest_rel.ends_with('/') {
        return Err("manifest path must not end with '/'".into());
    }
    if manifest_rel.contains('\\') {
        return Err("manifest path must not contain '\\'".into());
    }
    if manifest_rel.contains('@') {
        return Err("manifest path must not contain '@'".into());
    }
    if manifest_rel.contains(':') {
        return Err("manifest path must not contain ':'".into());
    }
    if manifest_rel.chars().any(char::is_control) {
        return Err("manifest path must not contain control characters".into());
    }
    let mut last_seg = "";
    for seg in manifest_rel.split('/') {
        match seg {
            "" => return Err("manifest path must not contain '//'".into()),
            "." => return Err("manifest path must not contain '.' segment".into()),
            ".." => return Err("manifest path must not contain '..' segment".into()),
            s => last_seg = s,
        }
    }
    if last_seg.len() <= ".toml".len() || !last_seg.ends_with(".toml") {
        return Err("manifest path must name a .toml file with a non-empty stem".into());
    }

    let Some((theorem, sha)) = rest.split_once('@') else {
        return Err("missing '@' separating theorem and sha hex".into());
    };
    if sha.contains('@') {
        return Err("expected exactly one '@'".into());
    }
    if theorem.is_empty() {
        return Err("theorem name must not be empty".into());
    }
    for seg in theorem.split('.') {
        if seg.is_empty()
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'')
        {
            return Err(format!(
                "invalid theorem segment {seg:?}: expected non-empty [A-Za-z0-9_']+"
            ));
        }
    }
    if sha.len() < MIN_HASH_HEX || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!(
            "sha must be at least {MIN_HASH_HEX} ASCII hex digits"
        ));
    }
    Ok(())
}

/// Format and validate an `EvidenceType::Proof` reference using the shared
/// grammar enforced by [`validate_proof_ref`].
pub fn format_proof_ref(manifest_rel: &str, theorem: &str, sha_hex: &str) -> Result<String, String> {
    let reference = format!("{manifest_rel}#{theorem}@{sha_hex}");
    validate_proof_ref(&reference)?;
    Ok(reference)
}

/// Check one record's stable parts against the standards. `Err` is a
/// hard violation (refuse the write); `Ok` carries what to record.
pub fn check(
    kind: Kind,
    body: &str,
    evidence: &[Evidence],
    policy: Policy,
) -> Result<Verdict, Violation> {
    if kind != Kind::Source {
        // M1: the 600-token cap is accounted in corrected tokens.
        let tokens = TokenCounter::count_accounted(body);
        if tokens > BODY_CAP_TOKENS {
            return Err(Violation::BodyTooLong {
                kind,
                tokens,
                cap: BODY_CAP_TOKENS,
            });
        }
    }
    let mut record_pointers = Vec::new();
    for (index, e) in evidence.iter().enumerate() {
        if e.reference.trim().is_empty() {
            return Err(Violation::EmptyReference { index });
        }
        match e.etype {
            EvidenceType::File if !hashed_file_ref(&e.reference) => {
                return Err(Violation::FileEvidenceUnhashed {
                    index,
                    reference: e.reference.clone(),
                });
            }
            EvidenceType::Record => match Pointer::parse(&e.reference) {
                Ok(p) => record_pointers.push((index, p)),
                Err(err) => {
                    return Err(Violation::RecordEvidenceInvalid {
                        index,
                        reference: e.reference.clone(),
                        detail: err.to_string(),
                    })
                }
            },
            EvidenceType::Proof => {
                if let Err(detail) = validate_proof_ref(&e.reference) {
                    return Err(Violation::ProofEvidenceInvalid {
                        index,
                        reference: e.reference.clone(),
                        detail,
                    });
                }
            }
            _ => {}
        }
    }
    let satisfied = kind.evidence_satisfied(evidence);
    if !satisfied && policy.strict {
        return Err(Violation::EvidenceUnmet {
            kind,
            expected: contract_names(kind.semantics().evidence_contract),
        });
    }
    Ok(Verdict {
        needs_evidence: !satisfied,
        record_pointers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(etype: EvidenceType, reference: &str) -> Evidence {
        Evidence {
            etype,
            reference: reference.into(),
            note: None,
            expect: None,
            interactive_ok: false,
        }
    }

    #[test]
    fn body_cap_applies_to_every_kind_but_source() {
        let long = "word ".repeat(BODY_CAP_TOKENS * 2);
        let err = check(Kind::Fact, &long, &[], Policy::default()).unwrap_err();
        assert!(
            matches!(
                err,
                Violation::BodyTooLong {
                    kind: Kind::Fact,
                    ..
                }
            ),
            "{err}"
        );
        assert!(check(Kind::Source, &long, &[], Policy::default()).is_ok());
        assert!(check(Kind::Fact, "short", &[], Policy::default()).is_ok());
    }

    #[test]
    fn body_cap_uses_corrected_tokens_for_cjk() {
        // 900 CJK chars: legacy est = 225 (under cap), corrected ~638 (over).
        let cjk = "向".repeat(900);
        assert!(crate::chunk::est_tokens(&cjk) < BODY_CAP_TOKENS);
        if crate::chunk::AccountingMode::from_env() == crate::chunk::AccountingMode::LegacyEst {
            // Legacy rollback: est_tokens pricing, under the cap.
            assert!(check(Kind::Fact, &cjk, &[], Policy::default()).is_ok());
        } else {
            let err = check(Kind::Fact, &cjk, &[], Policy::default()).unwrap_err();
            assert!(matches!(err, Violation::BodyTooLong { .. }), "{err}");
        }
        // Source kind exempt regardless of counting.
        assert!(check(Kind::Source, &cjk, &[], Policy::default()).is_ok());
    }

    #[test]
    fn contracts_flag_by_default_and_refuse_under_strict() {
        let v = check(Kind::Fact, "a claim", &[], Policy::default()).unwrap();
        assert!(v.needs_evidence);
        let err = check(Kind::Fact, "a claim", &[], Policy { strict: true }).unwrap_err();
        assert!(matches!(err, Violation::EvidenceUnmet { .. }), "{err}");
        let grounded = [ev(EvidenceType::Url, "https://example.com/spec")];
        let v = check(Kind::Fact, "a claim", &grounded, Policy { strict: true }).unwrap();
        assert!(!v.needs_evidence);
        // Kinds without a contract never flag, strict or not.
        assert!(
            !check(Kind::Persona, "x", &[], Policy { strict: true })
                .unwrap()
                .needs_evidence
        );
    }

    #[test]
    fn file_evidence_needs_a_hash_and_record_evidence_needs_a_pointer() {
        let bad = [ev(EvidenceType::File, "src/lib.rs")];
        assert!(matches!(
            check(Kind::Fact, "x", &bad, Policy::default()).unwrap_err(),
            Violation::FileEvidenceUnhashed { index: 0, .. }
        ));
        let bad = [ev(EvidenceType::File, "src/lib.rs@xyz")];
        assert!(check(Kind::Fact, "x", &bad, Policy::default()).is_err());
        let ok = [ev(EvidenceType::File, "src/lib.rs@abc123")];
        assert!(check(Kind::Fact, "x", &ok, Policy::default()).is_ok());

        let bad = [ev(EvidenceType::Record, "not a pointer")];
        assert!(matches!(
            check(Kind::Insight, "x", &bad, Policy::default()).unwrap_err(),
            Violation::RecordEvidenceInvalid { index: 0, .. }
        ));
        let ok = [
            ev(EvidenceType::Url, "https://example.com"),
            ev(
                EvidenceType::Record,
                "book:01ARZ3NDEKTSV4RRFFQ69G5FAV#40-88",
            ),
        ];
        let v = check(Kind::Insight, "chapter summary", &ok, Policy::default()).unwrap();
        assert_eq!(v.record_pointers.len(), 1);
        assert_eq!(v.record_pointers[0].0, 1);
        assert_eq!(
            v.record_pointers[0].1.to_string(),
            "book:01ARZ3NDEKTSV4RRFFQ69G5FAV#40-88"
        );
        let empty = [ev(EvidenceType::Command, "  ")];
        assert!(matches!(
            check(Kind::Procedure, "x", &empty, Policy::default()).unwrap_err(),
            Violation::EmptyReference { index: 0 }
        ));
    }

    #[test]
    fn proof_evidence_ref_validation() {
        for valid in [
            "verify.toml#ok@abcdef",
            "verification/m5/verify.toml#Braind.Proof.theorem_1'@012345ABCDEF",
            "a/b/c.toml#Foo.Bar@deadbeef1234",
        ] {
            let e = [ev(EvidenceType::Proof, valid)];
            let v = check(Kind::Fact, "proved", &e, Policy { strict: true }).unwrap();
            assert!(!v.needs_evidence, "{valid}");
        }
        assert_eq!(
            format_proof_ref("verification/verify.toml", "Decide.budgetAdmit", "012345abcdef").unwrap(),
            "verification/verify.toml#Decide.budgetAdmit@012345abcdef"
        );
        assert!(format_proof_ref("dir/a#b/verify.toml", "Demo.ok", "abcdef").is_err());
        assert!(format_proof_ref("README", "Demo.ok", "abcdef").is_err());
        for invalid in [
            "verify.toml",
            "README#Demo.ok@abcdef",
            "source.rs#Demo.ok@abcdef",
            ".toml#Demo.ok@abcdef",
            "C:/verify.toml#Demo.ok@abcdef",
            "dir/a@b/verify.toml#Demo.ok@abcdef",
            "a#b#c@abcdef",
            "#thm@abcdef",
            "/abs/verify.toml#thm@abcdef",
            "dir/../verify.toml#thm@abcdef",
            "dir/./verify.toml#thm@abcdef",
            "./verify.toml#thm@abcdef",
            "dir//verify.toml#thm@abcdef",
            "dir\\verify.toml#thm@abcdef",
            "dir/#thm@abcdef",
            "dir/\nverify.toml#thm@abcdef",
            "verify.toml#thm",
            "verify.toml#thm@abc@abcdef",
            "verify.toml#@abcdef",
            "verify.toml#.thm@abcdef",
            "verify.toml#thm.@abcdef",
            "verify.toml#Foo..Bar@abcdef",
            "verify.toml#bad-name@abcdef",
            "verify.toml#thm@abcde",
            "verify.toml#thm@abcdeg",
        ] {
            let e = [ev(EvidenceType::Proof, invalid)];
            let err = check(Kind::Fact, "proved", &e, Policy::default()).unwrap_err();
            assert!(
                matches!(err, Violation::ProofEvidenceInvalid { index: 0, .. }),
                "expected ProofEvidenceInvalid for {invalid:?}, got {err:?}"
            );
        }
    }
}
