//! Brain names (DESIGN-v1 §2): hierarchical paths of validated segments.
//!
//! `plan/foo`, `skills/rust`, `czakian/onyx/skills`. A name maps straight
//! onto nested directories, so validation happens at parse time and a
//! name can never traverse outside `brains/`. The canonical (global) form
//! is `<user>/<host>/<local path>`; local addressing omits the origin
//! prefix and resolves to this host.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::BrainError;

pub const MAX_SEGMENT_LEN: usize = 64;
pub const MAX_SEGMENTS: usize = 8;
/// Segments a LOCAL name may use: its canonical form adds `<user>/<host>`.
pub const MAX_LOCAL_SEGMENTS: usize = MAX_SEGMENTS - 2;

/// One `/`-free path segment: `[a-z0-9][a-z0-9_-]*`, at most 64 chars.
pub fn valid_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    let first = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    first && rest && seg.len() <= MAX_SEGMENT_LEN
}

/// A validated hierarchical brain name.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BrainName(String);

impl BrainName {
    pub fn parse(s: &str) -> Result<Self, BrainError> {
        let segments: Vec<&str> = s.split('/').collect();
        if segments.is_empty()
            || segments.len() > MAX_SEGMENTS
            || !segments.iter().all(|seg| valid_segment(seg))
        {
            return Err(BrainError::InvalidBrainName(s.to_string()));
        }
        Ok(BrainName(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// The first segment — the namespace (`plan`, `skills`, a project).
    pub fn namespace(&self) -> &str {
        self.segments().next().unwrap_or_default()
    }

    /// The name one level up, if any (`plan/foo/research` → `plan/foo`).
    pub fn parent(&self) -> Option<BrainName> {
        self.0
            .rsplit_once('/')
            .map(|(p, _)| BrainName(p.to_string()))
    }

    /// Is `self` equal to `prefix` or nested under it? `plan/foo` starts
    /// with `plan` but not with `pla`.
    pub fn starts_with(&self, prefix: &BrainName) -> bool {
        self.0 == prefix.0
            || (self.0.len() > prefix.0.len()
                && self.0.starts_with(&prefix.0)
                && self.0.as_bytes()[prefix.0.len()] == b'/')
    }

    /// The relative directory path under `brains/`.
    pub fn rel_path(&self) -> PathBuf {
        self.segments().collect()
    }

    /// `child` appended (`plan` + `foo` → `plan/foo`).
    pub fn join(&self, child: &str) -> Result<BrainName, BrainError> {
        BrainName::parse(&format!("{}/{child}", self.0))
    }

    /// The canonical global name of the partition at this local path whose
    /// manifest records `origin`: `<user>/<host>/<local>`. An imported
    /// partition already lives at its origin-qualified path (§2), so a path
    /// that starts with its own origin IS its canonical name. Refuses a
    /// local name too deep for the prefix (more than [`MAX_LOCAL_SEGMENTS`]).
    pub fn canonical(&self, origin: &HostOrigin) -> Result<BrainName, BrainError> {
        let prefix = format!("{}/{}/", origin.user, origin.host);
        if self.0.starts_with(&prefix) {
            return Ok(self.clone());
        }
        BrainName::parse(&format!("{prefix}{}", self.0)).map_err(|_| {
            BrainError::InvalidBrainName(format!(
                "{}: a local name has at most {MAX_LOCAL_SEGMENTS} segments (its canonical form adds user/host)",
                self.0
            ))
        })
    }

    /// Strip THIS host's origin prefix if present: `czakian/onyx/skills`
    /// addressed on czakian@onyx resolves to `skills`. Names under another
    /// origin are returned unchanged — they address an imported partition
    /// living at that literal path.
    pub fn localize(&self, origin: &HostOrigin) -> BrainName {
        let prefix = format!("{}/{}/", origin.user, origin.host);
        match self.0.strip_prefix(&prefix) {
            Some(rest) if !rest.is_empty() => BrainName(rest.to_string()),
            _ => self.clone(),
        }
    }
}

impl fmt::Display for BrainName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for BrainName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl FromStr for BrainName {
    type Err = BrainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        BrainName::parse(s)
    }
}

impl TryFrom<String> for BrainName {
    type Error = BrainError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        BrainName::parse(&s)
    }
}

impl From<BrainName> for String {
    fn from(n: BrainName) -> String {
        n.0
    }
}

/// A name or a prefix subscription, as written by a caller: a trailing
/// `/` means "everything under this" (`plan/`, `skills/`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NameSpec {
    Exact(BrainName),
    Prefix(BrainName),
}

impl NameSpec {
    pub fn parse(s: &str) -> Result<Self, BrainError> {
        match s.strip_suffix('/') {
            Some(p) => Ok(NameSpec::Prefix(BrainName::parse(p)?)),
            None => Ok(NameSpec::Exact(BrainName::parse(s)?)),
        }
    }

    pub fn name(&self) -> &BrainName {
        match self {
            NameSpec::Exact(n) | NameSpec::Prefix(n) => n,
        }
    }

    /// Does this spec cover `name`? An exact spec covers itself; a prefix
    /// covers itself and everything nested under it.
    pub fn covers(&self, name: &BrainName) -> bool {
        match self {
            NameSpec::Exact(n) => n == name,
            NameSpec::Prefix(p) => name.starts_with(p),
        }
    }
}

impl fmt::Display for NameSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NameSpec::Exact(n) => write!(f, "{n}"),
            NameSpec::Prefix(n) => write!(f, "{n}/"),
        }
    }
}

/// Where a partition was created: the first two segments of its canonical
/// name (§2). Stamped into the manifest; never typed locally.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HostOrigin {
    pub user: String,
    pub host: String,
}

impl HostOrigin {
    pub fn new(user: &str, host: &str) -> Result<Self, BrainError> {
        if !valid_segment(user) || !valid_segment(host) {
            return Err(BrainError::InvalidBrainName(format!("{user}/{host}")));
        }
        Ok(HostOrigin {
            user: user.to_string(),
            host: host.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_hierarchical_paths_of_valid_segments() {
        for ok in [
            "braind",
            "plan/foo",
            "skills/rust",
            "czakian/onyx/skills",
            "a2/b_c-d",
        ] {
            assert!(BrainName::parse(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            "",
            "/",
            "/lead",
            "trail/",
            "a//b",
            "Upper/x",
            "has space",
            "dot.dot",
            "../escape",
            "a/../b",
            "-lead/x",
        ] {
            assert!(BrainName::parse(bad).is_err(), "{bad:?} should be refused");
        }
        assert!(BrainName::parse(&"a".repeat(65)).is_err());
        assert!(BrainName::parse(&["a"; 9].join("/")).is_err());
    }

    #[test]
    fn structure_accessors() {
        let n = BrainName::parse("plan/foo/research").unwrap();
        assert_eq!(n.namespace(), "plan");
        assert_eq!(n.parent().unwrap().as_str(), "plan/foo");
        assert_eq!(n.parent().unwrap().parent().unwrap().as_str(), "plan");
        assert!(n.parent().unwrap().parent().unwrap().parent().is_none());
        assert_eq!(n.rel_path(), PathBuf::from("plan/foo/research"));
        assert_eq!(
            BrainName::parse("plan")
                .unwrap()
                .join("bar")
                .unwrap()
                .as_str(),
            "plan/bar"
        );
    }

    #[test]
    fn prefix_matching_is_segment_aware() {
        let plan = BrainName::parse("plan").unwrap();
        assert!(BrainName::parse("plan").unwrap().starts_with(&plan));
        assert!(BrainName::parse("plan/foo").unwrap().starts_with(&plan));
        assert!(BrainName::parse("plan/foo/x").unwrap().starts_with(&plan));
        assert!(!BrainName::parse("planning").unwrap().starts_with(&plan));
        assert!(!BrainName::parse("skills").unwrap().starts_with(&plan));

        let spec = NameSpec::parse("skills/").unwrap();
        assert!(matches!(spec, NameSpec::Prefix(_)));
        assert!(spec.covers(&BrainName::parse("skills").unwrap()));
        assert!(spec.covers(&BrainName::parse("skills/rust").unwrap()));
        assert!(!spec.covers(&BrainName::parse("skillset").unwrap()));
        let exact = NameSpec::parse("skills").unwrap();
        assert!(exact.covers(&BrainName::parse("skills").unwrap()));
        assert!(!exact.covers(&BrainName::parse("skills/rust").unwrap()));
        assert_eq!(spec.to_string(), "skills/");
        assert!(NameSpec::parse("/").is_err());
    }

    #[test]
    fn canonical_and_local_forms() {
        let origin = HostOrigin::new("czakian", "onyx").unwrap();
        let skills = BrainName::parse("skills").unwrap();
        assert_eq!(
            skills.canonical(&origin).unwrap().as_str(),
            "czakian/onyx/skills"
        );
        let canon = BrainName::parse("czakian/onyx/skills").unwrap();
        assert_eq!(canon.localize(&origin), skills);
        // Another origin's partition keeps its literal path.
        let remote = BrainName::parse("czakian/laptop/skills").unwrap();
        assert_eq!(remote.localize(&origin), remote);
        // An import lives at its origin-qualified path: that path IS its
        // canonical name, never prefixed twice.
        let laptop = HostOrigin::new("czakian", "laptop").unwrap();
        assert_eq!(remote.canonical(&laptop).unwrap(), remote);
        // A copy placed elsewhere is named under its manifest origin.
        assert_eq!(
            skills.canonical(&laptop).unwrap().as_str(),
            "czakian/laptop/skills"
        );
        // A local name must leave room for the prefix.
        let deep = BrainName::parse("a/b/c/d/e/f").unwrap();
        assert!(deep.canonical(&origin).is_ok());
        let too_deep = BrainName::parse("a/b/c/d/e/f/g").unwrap();
        assert!(too_deep.canonical(&origin).is_err());
        // The bare origin path is not a brain.
        let bare = BrainName::parse("czakian/onyx").unwrap();
        assert_eq!(bare.localize(&origin), bare);
        assert!(HostOrigin::new("Bad User", "onyx").is_err());
    }

    #[test]
    fn serde_roundtrip_validates() {
        let n: BrainName = serde_json::from_str("\"plan/foo\"").unwrap();
        assert_eq!(n.as_str(), "plan/foo");
        assert!(serde_json::from_str::<BrainName>("\"../x\"").is_err());
        assert_eq!(serde_json::to_string(&n).unwrap(), "\"plan/foo\"");
    }
}
