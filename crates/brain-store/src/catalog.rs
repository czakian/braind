//! The global catalog (DESIGN-v1 §7): strictly a rebuildable index over
//! every `state.sqlite` found by a RECURSIVE walk of `brains/`. Names are
//! hierarchical paths; a partition may be an interior node (`skills` above
//! `skills/rust`); a directory without a `state.sqlite` is a namespace.
//! Dropping a partition directory and rescanning IS the delete flow;
//! copying one in and rescanning IS the import flow. A corrupted or
//! outdated catalog costs a rescan, never data.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use brain_core::{BrainName, HostOrigin};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::error::{Result, StoreError};
use crate::partition::{Partition, LANCE_DIR, STATE_DB};
use crate::schema;

/// One catalog row — a partition's manifest summary plus counts.
#[derive(Debug, Clone, PartialEq)]
pub struct BrainEntry {
    /// The local hierarchical name (the directory path under `brains/`).
    pub name: BrainName,
    pub path: PathBuf,
    pub description: String,
    pub origin: HostOrigin,
    /// The name one level up, if any (`plan/foo` → `plan`), whether or
    /// not that level is itself a partition.
    pub parent: Option<BrainName>,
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
            // The catalog is DERIVED (rebuildable by rescan), so a foreign,
            // unowned, or OUTDATED file at its fixed path is not worth
            // refusing over: warn, replace, rescan rebuilds. A NEWER catalog
            // (SchemaTooNew) is never clobbered — that daemon owns it.
            Err(StoreError::NotAPartition(_)) | Err(StoreError::SchemaBehind { .. }) => {
                tracing::warn!(path = %path.display(),
                    "replacing unowned or outdated file at the catalog path (catalog is derived; rescan rebuilds it)");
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

    /// Rebuild the catalog from the partition directories, walking
    /// `brains/` recursively. The directory path is the registry identity
    /// (rename-by-mv works); a differing manifest `brain` value is
    /// tolerated with a warning — the partition stays self-describing, the
    /// directory stays authoritative. A directory holding `state.sqlite`
    /// is a partition AND is descended into (interior nodes); one without
    /// is a namespace and is descended into silently.
    pub fn rescan(&self, brains_dir: &Path) -> Result<ScanReport> {
        let mut report = ScanReport::default();
        let now = Utc::now().to_rfc3339();

        let mut found: Vec<(BrainName, PathBuf)> = Vec::new();
        walk(brains_dir, None, &mut found, &mut report)?;

        // Every partition directory that is PRESENT, whether or not it
        // opened: a transient failure (lock, permissions, half-finished
        // copy) must keep its existing catalog row, never delete it — only
        // a missing directory removes a brain from discovery.
        let mut present: Vec<String> = Vec::new();

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (name, dir) in found {
            present.push(name.to_string());
            // Open under the known brains root so the partition's
            // recorded source name is exactly this catalog identity.
            let summary = Partition::open_in(brains_dir, &dir).and_then(|p| {
                let m = p.manifest()?;
                let records = p.live_entity_count()?;
                let items = p.ledger().count()?;
                Ok((m, records, items))
            });
            match summary {
                Ok((m, record_count, item_count)) => {
                    if m.brain != name {
                        tracing::warn!(
                            dir = %name, manifest = %m.brain,
                            "partition manifest brain differs from directory path; directory wins"
                        );
                    }
                    tx.execute(
                        "INSERT INTO brains (name, path, description, origin_user, origin_host,
                                             parent, pinned, model, model_dim, record_count,
                                             item_count, last_scan_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                         ON CONFLICT(name) DO UPDATE SET
                           path = excluded.path,
                           description = excluded.description,
                           origin_user = excluded.origin_user,
                           origin_host = excluded.origin_host,
                           parent = excluded.parent,
                           pinned = excluded.pinned,
                           model = excluded.model,
                           model_dim = excluded.model_dim,
                           record_count = excluded.record_count,
                           item_count = excluded.item_count,
                           last_scan_at = excluded.last_scan_at",
                        params![
                            name.to_string(),
                            dir.display().to_string(),
                            m.description,
                            m.origin.user,
                            m.origin.host,
                            name.parent().map(|p| p.to_string()),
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
                    report.skipped.push(name.to_string());
                }
            }
        }

        // Drop rows whose directories are GONE (rm + rescan = delete) —
        // present-but-skipped directories keep their existing rows.
        let stale: Vec<String> = {
            let mut stmt = tx.prepare("SELECT name FROM brains")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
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

    /// Every registered partition equal to or nested under `prefix` — the
    /// subscription primitive behind prefix attach (§2).
    pub fn expand_prefix(&self, prefix: &BrainName) -> Result<Vec<BrainName>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT name FROM brains WHERE name = ?1 OR name LIKE ?2 ESCAPE '\\' ORDER BY name",
        )?;
        let like = format!("{}/%", escape_like(prefix.as_str()));
        let rows = stmt.query_map(params![prefix.as_str(), like], |r| r.get::<_, String>(0))?;
        rows.map(|r| {
            let n = r?;
            BrainName::parse(&n).map_err(StoreError::from)
        })
        .collect()
    }

    pub fn list(&self) -> Result<Vec<BrainEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!("SELECT {ENTRY_COLS} FROM brains ORDER BY name"))?;
        let rows = stmt.query_map([], row_to_entry)?;
        rows.map(|r| Ok(r?)).collect()
    }

    pub fn get(&self, name: &BrainName) -> Result<Option<BrainEntry>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {ENTRY_COLS} FROM brains WHERE name = ?1"),
                params![name.as_str()],
                row_to_entry,
            )
            .optional()?)
    }
}

const ENTRY_COLS: &str = "name, path, description, origin_user, origin_host, parent, pinned, model,
                          model_dim, record_count, item_count, last_scan_at";

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<BrainEntry> {
    let bad = |e: brain_core::BrainError| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    };
    let parent: Option<String> = r.get(5)?;
    Ok(BrainEntry {
        name: BrainName::parse(&r.get::<_, String>(0)?).map_err(bad)?,
        path: PathBuf::from(r.get::<_, String>(1)?),
        description: r.get(2)?,
        origin: HostOrigin::new(&r.get::<_, String>(3)?, &r.get::<_, String>(4)?).map_err(bad)?,
        parent: parent
            .map(|p| BrainName::parse(&p).map_err(bad))
            .transpose()?,
        pinned: r.get::<_, i64>(6)? != 0,
        model: r.get(7)?,
        model_dim: r.get::<_, i64>(8)? as usize,
        record_count: r.get::<_, i64>(9)? as usize,
        item_count: r.get::<_, i64>(10)? as usize,
        last_scan_at: r.get(11)?,
    })
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Recursive walk: collect (name, dir) for every directory holding a
/// `state.sqlite`, descending through partitions and namespaces alike but
/// never into `knowledge.lance/`. Directory names that are not valid name
/// segments are skipped loudly (they can never be addressed).
fn walk(
    dir: &Path,
    name: Option<&BrainName>,
    found: &mut Vec<(BrainName, PathBuf)>,
    report: &mut ScanReport,
) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(rd) => rd.collect::<std::io::Result<Vec<_>>>()?,
        // No brains directory yet = an empty registry, not an error.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let mut entries: Vec<_> = entries.into_iter().filter(|e| e.path().is_dir()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let seg = entry.file_name().to_string_lossy().to_string();
        if seg == LANCE_DIR {
            continue;
        }
        let child = match name {
            None => BrainName::parse(&seg),
            Some(n) => n.join(&seg),
        };
        let Ok(child) = child else {
            let shown = name.map(|n| format!("{n}/{seg}")).unwrap_or(seg);
            tracing::warn!(dir = %shown, "skipping directory with an unaddressable name");
            report.skipped.push(shown);
            continue;
        };
        let path = entry.path();
        if path.join(STATE_DB).is_file() {
            found.push((child.clone(), path.clone()));
        }
        walk(&path, Some(&child), found, report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partition::{Manifest, VersionMeta};
    use chrono::Utc;

    fn n(s: &str) -> BrainName {
        BrainName::parse(s).unwrap()
    }

    fn manifest(brain: &str, pinned: bool) -> Manifest {
        Manifest {
            brain: n(brain),
            description: format!("{brain} description"),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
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
        // A bare directory is a namespace (nothing to register, nothing to
        // complain about); an unaddressable one is skipped loudly.
        std::fs::create_dir_all(brains.join("empty-namespace")).unwrap();
        std::fs::create_dir_all(brains.join("Not A Brain")).unwrap();

        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.scanned, 2);
        assert_eq!(report.skipped, vec!["Not A Brain".to_string()]);

        let list = catalog.list().unwrap();
        assert_eq!(list.len(), 2);
        let alpha_entry = catalog.get(&n("alpha")).unwrap().unwrap();
        assert_eq!(alpha_entry.record_count, 1);
        assert!(!alpha_entry.pinned);
        assert_eq!(alpha_entry.origin.host, "testhost");
        assert!(alpha_entry.parent.is_none());
        assert!(catalog.get(&n("toolbox")).unwrap().unwrap().pinned);

        // rm + rescan = delete flow.
        std::fs::remove_dir_all(brains.join("alpha")).unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.removed, vec!["alpha".to_string()]);
        assert!(catalog.get(&n("alpha")).unwrap().is_none());
    }

    #[test]
    fn transiently_unopenable_partition_keeps_its_row() {
        let home = tempfile::tempdir().unwrap();
        let brains = home.path().join("brains");
        let catalog = Catalog::open(&home.path().join("catalog.sqlite")).unwrap();
        Partition::create(&brains.join("alpha"), &manifest("alpha", false)).unwrap();
        catalog.rescan(&brains).unwrap();
        assert!(catalog.get(&n("alpha")).unwrap().is_some());

        // Corrupt the state db: the directory is still PRESENT, so the
        // brain must stay discoverable — skipped, never removed.
        std::fs::write(brains.join("alpha").join("state.sqlite"), b"garbage").unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.skipped, vec!["alpha".to_string()]);
        assert!(report.removed.is_empty());
        assert!(
            catalog.get(&n("alpha")).unwrap().is_some(),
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
        assert!(catalog.get(&n("imported")).unwrap().is_some());
    }

    #[test]
    fn walk_is_recursive_with_interior_nodes_and_prefix_expansion() {
        let home = tempfile::tempdir().unwrap();
        let brains = home.path().join("brains");
        let catalog = Catalog::open(&home.path().join("catalog.sqlite")).unwrap();
        // skills is a partition AND the parent of skills/rust; plan/ is a
        // bare namespace holding two bundles, one with a sub-bundle.
        Partition::create(&brains.join("skills"), &manifest("skills", true)).unwrap();
        Partition::create(&brains.join("skills/rust"), &manifest("skills/rust", true)).unwrap();
        Partition::create(&brains.join("plan/foo"), &manifest("plan/foo", false)).unwrap();
        Partition::create(
            &brains.join("plan/foo/research"),
            &manifest("plan/foo/research", false),
        )
        .unwrap();
        Partition::create(&brains.join("plan/bar"), &manifest("plan/bar", false)).unwrap();
        Partition::create(&brains.join("planning"), &manifest("planning", false)).unwrap();

        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.scanned, 6, "{report:?}");
        assert!(report.skipped.is_empty(), "{report:?}");
        let names: Vec<String> = catalog
            .list()
            .unwrap()
            .iter()
            .map(|b| b.name.to_string())
            .collect();
        assert_eq!(
            names,
            [
                "plan/bar",
                "plan/foo",
                "plan/foo/research",
                "planning",
                "skills",
                "skills/rust"
            ]
        );
        assert_eq!(
            catalog
                .get(&n("plan/foo/research"))
                .unwrap()
                .unwrap()
                .parent,
            Some(n("plan/foo"))
        );
        assert_eq!(
            catalog.get(&n("plan/foo")).unwrap().unwrap().parent,
            Some(n("plan"))
        );

        // Prefix expansion is segment-aware: plan/ never captures planning.
        let under = |p: &str| -> Vec<String> {
            catalog
                .expand_prefix(&n(p))
                .unwrap()
                .iter()
                .map(|b| b.to_string())
                .collect()
        };
        assert_eq!(under("plan"), ["plan/bar", "plan/foo", "plan/foo/research"]);
        assert_eq!(under("skills"), ["skills", "skills/rust"]);
        assert_eq!(under("plan/foo"), ["plan/foo", "plan/foo/research"]);
        assert!(under("nothing").is_empty());

        // Removing an interior node's own store keeps its children.
        std::fs::remove_file(brains.join("skills/state.sqlite")).unwrap();
        let report = catalog.rescan(&brains).unwrap();
        assert_eq!(report.removed, vec!["skills".to_string()]);
        assert_eq!(under("skills"), ["skills/rust"]);
    }

    #[test]
    fn outdated_catalog_is_rebuilt_not_refused() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("catalog.sqlite");
        let brains = home.path().join("brains");
        Partition::create(&brains.join("alpha"), &manifest("alpha", false)).unwrap();
        {
            let c = Catalog::open(&path).unwrap();
            c.rescan(&brains).unwrap();
        }
        // Age the file: an owned catalog behind the build.
        let raw = Connection::open(&path).unwrap();
        raw.execute_batch("PRAGMA user_version = 1;").unwrap();
        drop(raw);
        let c = Catalog::open(&path).unwrap();
        assert!(
            c.list().unwrap().is_empty(),
            "rebuilt empty; rescan refills"
        );
        c.rescan(&brains).unwrap();
        assert!(c.get(&n("alpha")).unwrap().is_some());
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
