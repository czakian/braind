//! The shared taxonomy (§3.3): one host-level controlled vocabulary of
//! hierarchical topic paths, so a topic means the same thing in every
//! region. Journaled, exported with brains, merged on import. Graduation
//! from free tags is dream-defrag work (Phase 4); Phase 0 pins the shape
//! and the merge rule.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{BrainError, Result};

/// A topic path: lowercase, slash-delimited (`rust/async/channels`).
pub type TopicPath = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Taxonomy {
    /// Keyed by path; BTreeMap keeps exports deterministic/diff-able.
    pub terms: BTreeMap<TopicPath, Term>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Term {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Free tags that graduated into this term (kept as synonyms so old
    /// tag-filtered queries keep matching).
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// Validation for topic paths: lowercase segments, slash-delimited, no
/// empty segments.
pub fn validate_path(path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(BrainError::InvalidTaxonomy("empty topic path".into()));
    }
    for seg in path.split('/') {
        if seg.is_empty() {
            return Err(BrainError::InvalidTaxonomy(format!(
                "empty segment in topic path {path:?}"
            )));
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(BrainError::InvalidTaxonomy(format!(
                "topic segment {seg:?} in {path:?} must be lowercase ascii/digits/-/_"
            )));
        }
    }
    Ok(())
}

impl Taxonomy {
    pub fn from_toml(s: &str) -> Result<Self> {
        let t: Self = toml::from_str(s)?;
        for path in t.terms.keys() {
            validate_path(path)?;
        }
        Ok(t)
    }

    pub fn to_toml(&self) -> Result<String> {
        toml::to_string_pretty(self)
            .map_err(|e| BrainError::InvalidTaxonomy(format!("serialize: {e}")))
    }

    pub fn insert(&mut self, path: impl Into<TopicPath>, term: Term) -> Result<()> {
        let path = path.into();
        validate_path(&path)?;
        self.terms.insert(path, term);
        Ok(())
    }

    /// Import merge (§3.3): term-by-term union. Descriptions: local wins
    /// when both exist (placement/wording conflicts are dream-queue work,
    /// not import-time coin flips); aliases union.
    pub fn merge(&mut self, other: &Taxonomy) {
        for (path, incoming) in &other.terms {
            match self.terms.get_mut(path) {
                None => {
                    self.terms.insert(path.clone(), incoming.clone());
                }
                Some(local) => {
                    if local.description.is_none() {
                        local.description = incoming.description.clone();
                    }
                    for alias in &incoming.aliases {
                        if !local.aliases.contains(alias) {
                            local.aliases.push(alias.clone());
                        }
                    }
                }
            }
        }
    }

    /// All ancestors implied by the stored paths — `rust/async/channels`
    /// implies `rust/async` and `rust` for subtree-scoped search (§5.6
    /// `within: topic`).
    pub fn contains_or_implies(&self, path: &str) -> bool {
        self.terms.contains_key(path)
            || self
                .terms
                .keys()
                .any(|k| k.starts_with(path) && k.as_bytes().get(path.len()) == Some(&b'/'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_paths() {
        assert!(validate_path("rust/async/channels").is_ok());
        assert!(validate_path("infra/ci/github-actions").is_ok());
        assert!(validate_path("Rust/Async").is_err());
        assert!(validate_path("rust//async").is_err());
        assert!(validate_path("").is_err());
    }

    #[test]
    fn merge_is_union_with_local_precedence() {
        let mut a = Taxonomy::default();
        a.insert(
            "rust/async",
            Term {
                description: Some("async rust".into()),
                aliases: vec!["tokio".into()],
            },
        )
        .unwrap();

        let mut b = Taxonomy::default();
        b.insert(
            "rust/async",
            Term {
                description: Some("different wording".into()),
                aliases: vec!["async-rust".into()],
            },
        )
        .unwrap();
        b.insert("db/lancedb", Term::default()).unwrap();

        a.merge(&b);
        assert_eq!(a.terms.len(), 2);
        let t = &a.terms["rust/async"];
        assert_eq!(t.description.as_deref(), Some("async rust")); // local wins
        assert_eq!(t.aliases, vec!["tokio", "async-rust"]); // union

        // Idempotent.
        let before = a.clone();
        a.merge(&b);
        assert_eq!(a, before);
    }

    #[test]
    fn subtree_implication() {
        let mut t = Taxonomy::default();
        t.insert("rust/async/channels", Term::default()).unwrap();
        assert!(t.contains_or_implies("rust/async/channels"));
        assert!(t.contains_or_implies("rust/async"));
        assert!(t.contains_or_implies("rust"));
        assert!(!t.contains_or_implies("rus"));
        assert!(!t.contains_or_implies("db"));
    }

    #[test]
    fn toml_round_trip() {
        let mut t = Taxonomy::default();
        t.insert(
            "perf/benchmarks",
            Term {
                description: Some("benchmark methodology and results".into()),
                aliases: vec![],
            },
        )
        .unwrap();
        let s = t.to_toml().unwrap();
        let back = Taxonomy::from_toml(&s).unwrap();
        assert_eq!(t, back);
    }
}
