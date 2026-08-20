//! The global catalog (DESIGN-v1 §7): strictly a rebuildable index over
//! `brains/*/state.sqlite` manifests. Dropping a partition directory and
//! rescanning IS the delete flow; copying one in and rescanning IS the
//! import flow. A corrupted catalog costs a rescan, never data.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::error::Result;
use crate::partition::Partition;
use crate::schema;

/// One catalog row — a partition's manifest summary plus counts.
#[derive(Debug, Clone, PartialEq)]
pub struct BrainEntry {
    pub name: String,
    pub path: PathBuf,
    pub description: String,
    pub scope: String,
    pub parent: Option<String>,
    pub pinned: bool,
    pub model: String,
    pub model_dim: usize,
    pub record_count: usize,
    pub item_count: usize,
    pub last_scan_at: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanReport {
    pub scanned: usize,
    /// Directories under brains/ that failed to open as partitions —
    /// skipped loudly (tracing::warn), never half-registered.
    pub skipped: Vec<String>,
    /// Catalog rows whose directory is gone, removed by this scan.
    pub removed: Vec<String>,
}

pub struct Catalog {
    conn: Mutex<Connection>,
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        match schema::init_catalog(&conn, &path.display().to_string()) {
            Ok(()) => {}
            // The catalog is DERIVED (rebuildable by rescan), so a foreign
            // or unowned file at its fixed path is not worth refusing over:
            // warn, replace, rescan rebuilds. A NEWER catalog (SchemaTooNew)
            // is never clobbered — that daemon owns it.
            Err(crate::error::StoreError::NotAPartition(_)) => {
                tracing::warn!(path = %path.display(),
                    "replacing unowned file at the catalog path (catalog is derived; rescan rebuilds it)");
                drop(conn);
                std::fs::remove_file(path)?;
                for suffix in ["-wal", "-shm"] {
                    let side = path.with_file_name(format!(
                        "{}{suffix}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    let _ = std::fs::remove_file(side);
                }
                let conn = Connection::open(path)?;
                schema::init_catalog(&conn, &path.display().to_string())?;
                return Ok(Catalog {
                    conn: Mutex::new(conn),
                });
            }
            Err(e) => return Err(e),
        }
        Ok(Catalog {
            conn: Mutex::new(conn),
        })
    }

    /// Rebuild the catalog from the partition directories. The directory
    /// name is the registry identity (rename-by-mv works); a differing
    /// manifest `brain` value is tolerated with a warning — the partition
    /// stays self-describing, the directory stays authoritative.
    pub fn rescan(&self, brains_dir: &Path) -> Result<ScanReport> {
        let mut report = ScanReport::default();
        let now = Utc::now().to_rfc3339();

        let entries = match std::fs::read_dir(brains_dir) {
            Ok(rd) => rd.collect::<std::io::Result<Vec<_>>>()?,
            // No brains directory yet = an empty registry, not an error.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };

        // Every directory that is PRESENT, whether or not it opened: a
        // transient failure (lock, permissions, half-finished copy) must
        // keep its existing catalog row, never delete it — only a missing
        // directory removes a brain from discovery.
        let mut present: Vec<String> = Vec::new();

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for entry in entries {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            present.push(name.clone());
            let summary = Partition::open(&dir).and_then(|p| {
                let m = p.manifest()?;
                let records = p.live_entity_count()?;
                let items = p.item_count()?;
                Ok((m, records, items))
            });
            match summary {
                Ok((m, record_count, item_count)) => {
                    if m.brain != name {
                        tracing::warn!(
                            dir = %name, manifest = %m.brain,
                            "partition manifest brain differs from directory name; directory wins"
                        );
                    }
                    tx.execute(
                        "INSERT INTO brains (name, path, description, scope, parent, pinned,
                                             model, model_dim, record_count, item_count, last_scan_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                         ON CONFLICT(name) DO UPDATE SET
                           path = excluded.path,
                           description = excluded.description,
                           scope = excluded.scope,
                           parent = excluded.parent,
                           pinned = excluded.pinned,
                           model = excluded.model,
                           model_dim = excluded.model_dim,
                           record_count = excluded.record_count,
                           item_count = excluded.item_count,
                           last_scan_at = excluded.last_scan_at",
                        params![
                            name,
                            dir.display().to_string(),
                            m.description,
                            m.scope.to_string(),
                            m.parent,
                            m.pinned as i64,
                            m.model,
                            m.model_dim as i64,
                            record_count as i64,
                            item_count as i64,
                            now,
                        ],
                    )?;
                    report.scanned += 1;
                }
                Err(e) => {
                    tracing::warn!(dir = %name, error = %e, "skipping unopenable partition");
                    report.skipped.push(name);
                }
            }
        }

        // Drop rows whose directories are GONE (rm + rescan = delete) —
        // present-but-skipped directories keep their existing rows.
        let stale: Vec<String> = {
            let mut stmt = tx.prepare("SELECT name FROM brains")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.filter_map(|r| r.ok())
                .filter(|n| !present.contains(n))
                .collect()
        };
        for name in &stale {
            tx.execute("DELETE FROM brains WHERE name = ?1", params![name])?;
            report.removed.push(name.clone());
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('last_full_scan', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![now],
        )?;
        tx.commit()?;
        Ok(report)
    }

    pub fn list(&self) -> Result<Vec<BrainEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT name, path, description, scope, parent, pinned, model, model_dim,
                    record_count, item_count, last_scan_at
             FROM brains ORDER BY name",
        )?;
        let rows = stmt.query_map([], row_to_entry)?;
        rows.map(|r| Ok(r?)).collect()
    }

    pub fn get(&self, name: &str) -> Result<Option<BrainEntry>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT name, path, description, scope, parent, pinned, model, model_dim,
                        record_count, item_count, last_scan_at
                 FROM brains WHERE name = ?1",
                params![name],
                row_to_entry,
            )
            .optional()?)
    }
}

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<BrainEntry> {
    Ok(BrainEntry {
        name: r.get(0)?,
        path: PathBuf::from(r.get::<_, String>(1)?),
        description: r.get(2)?,
        scope: r.get(3)?,
        parent: r.get(4)?,
        pinned: r.get::<_, i64>(5)? != 0,
        model: r.get(6)?,
        model_dim: r.get::<_, i64>(7)? as usize,
        record_count: r.get::<_, i64>(8)? as usize,
        item_count: r.get::<_, i64>(9)? as usize,
        last_scan_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::{Manifest, Scope, VersionMeta};
    use chrono::Utc;

    fn manifest(brain: &str, pinned: bool) -> Manifest {
        Manifest {
            brain: brain.to_string(),
            description: format!("{brain} description"),
            scope: Scope::Project,
            parent: None,
            model: "BAAI/bge-m3".into(),
            model_revision: "abc".into(),
            model_dim: 1024,
            pinned,
            default_window_days: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn rescan_registers_counts_and_removes() {
        let home = tempfile::tempdir().unwrap();
        let brains = home.path().join("brains");
        let catalog = Catalog::open(&home.path().join("catalog.sqlite")).unwrap();

        // Empty registry scans clean.
        let empty = catalog.rescan(&brains).unwrap();
        assert_eq!(empty.scanned, 0);

        let alpha = Partition::create(&brains.join("alpha"), &manifest("alpha", false)).unwrap();
        alpha
            .apply_version(&VersionMeta {
                entity_id: "e1".into(),
                version_id: "v1".into(),
                rev: 1,
                tombstone: false,
                links: vec![],
                topics: vec![],
            })
            .unwrap();
        Partition::create(&brains.join("toolbox"), &manifest("toolbox", true)).unwrap();
        // A stray non-partition directory is skipped loudly, not registered.
        std::fs::create_dir_all(brains.join("not-a-brain")).unwrap();

        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.scanned, 2);
        assert_eq!(report.skipped, vec!["not-a-brain".to_string()]);

        let list = catalog.list().unwrap();
        assert_eq!(list.len(), 2);
        let alpha_entry = catalog.get("alpha").unwrap().unwrap();
        assert_eq!(alpha_entry.record_count, 1);
        assert!(!alpha_entry.pinned);
        assert!(catalog.get("toolbox").unwrap().unwrap().pinned);

        // rm + rescan = delete flow.
        std::fs::remove_dir_all(brains.join("alpha")).unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.removed, vec!["alpha".to_string()]);
        assert!(catalog.get("alpha").unwrap().is_none());
    }

    #[test]
    fn transiently_unopenable_partition_keeps_its_row() {
        let home = tempfile::tempdir().unwrap();
        let brains = home.path().join("brains");
        let catalog = Catalog::open(&home.path().join("catalog.sqlite")).unwrap();
        Partition::create(&brains.join("alpha"), &manifest("alpha", false)).unwrap();
        catalog.rescan(&brains).unwrap();
        assert!(catalog.get("alpha").unwrap().is_some());

        // Corrupt the state db: the directory is still PRESENT, so the
        // brain must stay discoverable — skipped, never removed.
        std::fs::write(brains.join("alpha").join("state.sqlite"), b"garbage").unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.skipped, vec!["alpha".to_string()]);
        assert!(report.removed.is_empty());
        assert!(
            catalog.get("alpha").unwrap().is_some(),
            "transient open failure must not delete the catalog row"
        );
    }

    #[test]
    fn catalog_self_heals_over_a_foreign_file() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("catalog.sqlite");
        let foreign = Connection::open(&path).unwrap();
        foreign
            .execute_batch("CREATE TABLE other_tool (x TEXT); PRAGMA user_version = 1;")
            .unwrap();
        drop(foreign);
        // Derived data: the unowned file is replaced, not refused.
        let catalog = Catalog::open(&path).unwrap();
        assert!(catalog.list().unwrap().is_empty());
    }

    #[test]
    fn copied_partition_appears_under_directory_name() {
        let home = tempfile::tempdir().unwrap();
        let brains = home.path().join("brains");
        let catalog = Catalog::open(&home.path().join("catalog.sqlite")).unwrap();
        Partition::create(&brains.join("original"), &manifest("original", false)).unwrap();
        catalog.rescan(&brains).unwrap();

        // Simulate `cp -r` from another host: same content, new dir name.
        copy_dir(&brains.join("original"), &brains.join("imported")).unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.scanned, 2);
        // Directory name wins as identity even though manifest says "original".
        assert!(catalog.get("imported").unwrap().is_some());
    }

    fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let dst = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_dir(&entry.path(), &dst)?;
            } else {
                std::fs::copy(entry.path(), &dst)?;
            }
        }
        Ok(())
    }
}
