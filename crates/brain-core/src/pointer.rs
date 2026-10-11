//! Typed pointers (DESIGN-v1 §8.2): every search hit, lead, link, and
//! evidence reference is one of these — a pointer back into a backing
//! source, with ONE grammar, ONE parser, ONE formatter.
//!
//! ```text
//! brain:entity              a record (its current version)
//! brain:entity#12           one chunk of it
//! brain:entity#12-40        a chunk range (inclusive)
//! brain:collection:key      a row — a ledger item (items:7) or a document
//! ```
//!
//! Brain names contain `/` but never `:`; entity ids are ULIDs (no `:` or
//! `#`); collection names are name segments. So the shape is decided by
//! the number of `:`-separated parts.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::BrainError;
use crate::name::{valid_segment, BrainName};

/// Inclusive chunk range within one record version. A FOCUS (`#12`,
/// `exact = false`) names one chunk the reader wants context around; an
/// EXACT range (`#12-40`, or `#7-7`, `exact = true`) names precisely those
/// chunks and nothing else — continuations are always exact so a follow
/// can never re-expand neighbors and walk backwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkRange {
    pub start: u32,
    pub end: u32,
    pub exact: bool,
}

impl ChunkRange {
    /// A focus: one chunk, neighbors welcome.
    pub fn single(i: u32) -> Self {
        ChunkRange {
            start: i,
            end: i,
            exact: false,
        }
    }

    /// An exact inclusive span (`start <= end`).
    pub fn span(start: u32, end: u32) -> Self {
        ChunkRange {
            start,
            end: end.max(start),
            exact: true,
        }
    }

    pub fn contains(&self, i: u32) -> bool {
        self.start <= i && i <= self.end
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Pointer {
    Record {
        brain: BrainName,
        entity: String,
    },
    Chunk {
        brain: BrainName,
        entity: String,
        range: ChunkRange,
    },
    Row {
        brain: BrainName,
        collection: String,
        key: String,
    },
}

/// Entity ids are ULIDs (Crockford base32, 26 chars) — but the pre-v1
/// fixtures and tests use short ids, so the check is charset-only.
pub fn valid_entity_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl Pointer {
    pub fn record(brain: BrainName, entity: impl Into<String>) -> Self {
        Pointer::Record {
            brain,
            entity: entity.into(),
        }
    }

    pub fn chunk(brain: BrainName, entity: impl Into<String>, range: ChunkRange) -> Self {
        Pointer::Chunk {
            brain,
            entity: entity.into(),
            range,
        }
    }

    pub fn row(brain: BrainName, collection: impl Into<String>, key: impl Into<String>) -> Self {
        Pointer::Row {
            brain,
            collection: collection.into(),
            key: key.into(),
        }
    }

    /// The ledger row pointer for an item id.
    pub fn item(brain: BrainName, id: i64) -> Self {
        Pointer::row(brain, "items", id.to_string())
    }

    pub fn parse(s: &str) -> Result<Self, BrainError> {
        let invalid = || BrainError::InvalidPointer(s.to_string());
        let parts: Vec<&str> = s.split(':').collect();
        match parts.as_slice() {
            [brain, entity_part] => {
                let brain = BrainName::parse(brain).map_err(|_| invalid())?;
                let (entity, range) = match entity_part.split_once('#') {
                    None => (*entity_part, None),
                    Some((e, r)) => (e, Some(parse_range(r).ok_or_else(invalid)?)),
                };
                if !valid_entity_id(entity) {
                    return Err(invalid());
                }
                Ok(match range {
                    None => Pointer::record(brain, entity),
                    Some(range) => Pointer::chunk(brain, entity, range),
                })
            }
            [brain, collection, key] => {
                let brain = BrainName::parse(brain).map_err(|_| invalid())?;
                if !valid_segment(collection) || key.is_empty() || key.contains(['#', '/']) {
                    return Err(invalid());
                }
                Ok(Pointer::row(brain, *collection, *key))
            }
            _ => Err(invalid()),
        }
    }

    pub fn brain(&self) -> &BrainName {
        match self {
            Pointer::Record { brain, .. }
            | Pointer::Chunk { brain, .. }
            | Pointer::Row { brain, .. } => brain,
        }
    }

    /// The same target addressed under another spelling of its brain
    /// (local ↔ canonical, §2).
    pub fn with_brain(self, brain: BrainName) -> Pointer {
        match self {
            Pointer::Record { entity, .. } => Pointer::record(brain, entity),
            Pointer::Chunk { entity, range, .. } => Pointer::chunk(brain, entity, range),
            Pointer::Row {
                collection, key, ..
            } => Pointer::row(brain, collection, key),
        }
    }

    /// The record this pointer belongs to (a chunk pointer's record is the
    /// record; a row has none).
    pub fn as_record(&self) -> Option<Pointer> {
        match self {
            Pointer::Record { .. } => Some(self.clone()),
            Pointer::Chunk { brain, entity, .. } => Some(Pointer::record(brain.clone(), entity)),
            Pointer::Row { .. } => None,
        }
    }

    /// The `<collection>:<key>` back-reference a row projection stores —
    /// the within-brain part of a row pointer.
    pub fn row_ref(&self) -> Option<String> {
        match self {
            Pointer::Row {
                collection, key, ..
            } => Some(format!("{collection}:{key}")),
            _ => None,
        }
    }

    /// Rebuild a row pointer from a stored `<collection>:<key>` row_ref.
    pub fn from_row_ref(brain: BrainName, row_ref: &str) -> Result<Self, BrainError> {
        Pointer::parse(&format!("{brain}:{row_ref}"))
    }

    /// Which kind of source this points into — the bridge selector.
    pub fn source(&self) -> &'static str {
        match self {
            Pointer::Record { .. } => "record",
            Pointer::Chunk { .. } => "chunk",
            Pointer::Row { .. } => "row",
        }
    }
}

fn parse_range(r: &str) -> Option<ChunkRange> {
    match r.split_once('-') {
        None => r.parse().ok().map(ChunkRange::single),
        Some((a, b)) => {
            let (start, end) = (a.parse().ok()?, b.parse().ok()?);
            (start <= end).then(|| ChunkRange::span(start, end))
        }
    }
}

impl fmt::Display for Pointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pointer::Record { brain, entity } => write!(f, "{brain}:{entity}"),
            Pointer::Chunk {
                brain,
                entity,
                range,
            } if !range.exact => write!(f, "{brain}:{entity}#{}", range.start),
            Pointer::Chunk {
                brain,
                entity,
                range,
            } => write!(f, "{brain}:{entity}#{}-{}", range.start, range.end),
            Pointer::Row {
                brain,
                collection,
                key,
            } => write!(f, "{brain}:{collection}:{key}"),
        }
    }
}

impl FromStr for Pointer {
    type Err = BrainError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Pointer::parse(s)
    }
}

impl TryFrom<String> for Pointer {
    type Error = BrainError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        Pointer::parse(&s)
    }
}

impl From<Pointer> for String {
    fn from(p: Pointer) -> String {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> BrainName {
        BrainName::parse(s).unwrap()
    }

    #[test]
    fn grammar_roundtrips_every_shape() {
        let cases = [
            (
                "plan/foo:01ARZ3NDEKTSV4RRFFQ69G5FAV",
                Pointer::record(b("plan/foo"), "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            ),
            (
                "book:01ARZ3NDEKTSV4RRFFQ69G5FAV#12",
                Pointer::chunk(
                    b("book"),
                    "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                    ChunkRange::single(12),
                ),
            ),
            (
                "book:01ARZ3NDEKTSV4RRFFQ69G5FAV#12-40",
                Pointer::chunk(
                    b("book"),
                    "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                    ChunkRange::span(12, 40),
                ),
            ),
            (
                // An exact one-chunk range is NOT a focus: it round-trips.
                "book:01ARZ3NDEKTSV4RRFFQ69G5FAV#7-7",
                Pointer::chunk(
                    b("book"),
                    "01ARZ3NDEKTSV4RRFFQ69G5FAV",
                    ChunkRange::span(7, 7),
                ),
            ),
            ("plan/foo:items:7", Pointer::item(b("plan/foo"), 7)),
            (
                "czakian/onyx/skills:decisions:adr-0012",
                Pointer::row(b("czakian/onyx/skills"), "decisions", "adr-0012"),
            ),
        ];
        for (text, want) in cases {
            let got = Pointer::parse(text).unwrap();
            assert_eq!(got, want, "{text}");
            assert_eq!(got.to_string(), text);
            let json = serde_json::to_string(&got).unwrap();
            assert_eq!(serde_json::from_str::<Pointer>(&json).unwrap(), got);
        }
    }

    #[test]
    fn malformed_pointers_refuse() {
        for bad in [
            "",
            "noseparator",
            "Bad/Name:01ARZ",
            "b:",
            "b:e#",
            "b:e#x",
            "b:e#5-3",
            "b:e#1-2-3",
            "b:items:",
            "b:Items:7",
            "b:items:7:8",
            "b:items:a/b",
            "../x:01ARZ",
            "b:e:k#1",
        ] {
            assert!(Pointer::parse(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn navigation_helpers() {
        let c = Pointer::parse("book:E1#3-5").unwrap();
        assert_eq!(c.as_record().unwrap().to_string(), "book:E1");
        assert_eq!(c.source(), "chunk");
        assert!(c.as_record().unwrap().row_ref().is_none());
        let r = Pointer::item(b("plan/foo"), 7);
        assert_eq!(r.row_ref().as_deref(), Some("items:7"));
        assert!(r.as_record().is_none());
        assert_eq!(Pointer::from_row_ref(b("plan/foo"), "items:7").unwrap(), r);
        assert_eq!(r.brain().as_str(), "plan/foo");
        let range = ChunkRange::span(2, 4);
        assert!(range.contains(2) && range.contains(4) && !range.contains(5));
        assert!(range.exact && !ChunkRange::single(2).exact);
        assert_ne!(ChunkRange::span(2, 2), ChunkRange::single(2));
    }
}
