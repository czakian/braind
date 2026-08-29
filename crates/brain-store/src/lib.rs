//! brain-store: the v1 partition store (DESIGN-v1 §2, §6, §7).
//!
//! A brain partition is a self-contained directory — `state.sqlite` (the
//! exact plane: ledger, feedback, manifest, derived shadow/link indexes)
//! plus `knowledge.lance/` (the semantic plane: records, chunks, state
//! projections). The global catalog is a rebuildable index over the
//! partition directories; nothing is authoritative in an index.

pub mod catalog;
pub mod error;
pub mod knowledge;
pub mod ledger;
pub mod partition;
pub mod schema;

use std::path::{Path, PathBuf};

pub use catalog::{BrainEntry, Catalog, ScanReport};
pub use error::{Result, StoreError};
pub use knowledge::{
    heal, publish, ChunkHit, ChunkRow, Knowledge, RecordRow, SearchSpec, StateHit, StateRow,
};
pub use ledger::{Item, ItemDetail, ItemFilter, ItemUpdate};
pub use partition::{Manifest, Outcome, Partition, RebuildStats, Scope, ShadowEntry, VersionMeta};

/// Brain names become directory names, so they are validated before any
/// path is formed: lowercase alphanumeric start, then `[a-z0-9_-]`, at
/// most 64 chars. Refuses traversal by construction.
pub fn validate_brain_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let valid_first = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let valid_rest =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if valid_first && valid_rest && name.len() <= 64 {
        Ok(())
    } else {
        Err(StoreError::InvalidBrainName(name.to_string()))
    }
}

/// Path layout under the braind home (DESIGN-v1 §2).
#[derive(Debug, Clone)]
pub struct BraindHome {
    root: PathBuf,
}

impl BraindHome {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        BraindHome { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn catalog_path(&self) -> PathBuf {
        self.root.join("catalog.sqlite")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.root.join("braind.lock")
    }

    pub fn token_path(&self) -> PathBuf {
        self.root.join("token")
    }

    pub fn brains_dir(&self) -> PathBuf {
        self.root.join("brains")
    }

    /// The directory for a named brain — name validated first, so a name
    /// can never traverse outside `brains/`.
    pub fn brain_dir(&self, name: &str) -> Result<PathBuf> {
        validate_brain_name(name)?;
        Ok(self.brains_dir().join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brain_names_are_validated() {
        for ok in [
            "braind",
            "maintenance-audit",
            "in8-proving",
            "x",
            "a2",
            "snake_case",
        ] {
            assert!(validate_brain_name(ok).is_ok(), "{ok:?} should be valid");
        }
        for bad in [
            "",
            "-leading",
            "_leading",
            "Upper",
            "has space",
            "dot.dot",
            "../escape",
            "a/b",
        ] {
            assert!(
                validate_brain_name(bad).is_err(),
                "{bad:?} should be refused"
            );
        }
        let long = "a".repeat(65);
        assert!(validate_brain_name(&long).is_err());
    }

    #[test]
    fn home_paths() {
        let home = BraindHome::new("/tmp/x");
        assert_eq!(home.catalog_path(), PathBuf::from("/tmp/x/catalog.sqlite"));
        assert_eq!(
            home.brain_dir("alpha").unwrap(),
            PathBuf::from("/tmp/x/brains/alpha")
        );
        assert!(home.brain_dir("../evil").is_err());
    }

    /// The runtime half of the P2 dependency spike: lancedb actually
    /// connects and serves a database directory in-process.
    #[tokio::test]
    async fn lancedb_connects_in_process() {
        let dir = tempfile::tempdir().unwrap();
        let db = lancedb::connect(dir.path().to_str().unwrap())
            .execute()
            .await
            .unwrap();
        let names = db.table_names().execute().await.unwrap();
        assert!(names.is_empty());
    }
}
