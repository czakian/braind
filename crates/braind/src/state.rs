//! Shared daemon state (DESIGN-v1 §8): one set of partition handles per
//! host, sessions keyed to the MCP transport session id.
//!
//! Partitions load once and are shared — every read and write flows
//! through the same handles, so writes are read-after-write visible to
//! all sessions on the host with no invalidation protocol (§2).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brain_core::{BrainName, HostOrigin, NameSpec};
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_store::partition::{LANCE_DIR, STATE_DB};
use brain_store::{heal, BraindHome, Catalog, Knowledge, Manifest, Partition, StoreError};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

use crate::config::Config;
use crate::projection::{ProjectionDirty, Projector};

/// One open brain: the shared handles plus the per-brain write mutex —
/// writer exclusion is in-process because the daemon is the only writer
/// on the host (§2).
pub struct OpenBrain {
    pub name: BrainName,
    /// The partition's canonical name (§2): the spelling persisted
    /// references and the link index use, stable across a copy to another
    /// host.
    pub canonical: BrainName,
    pub partition: Partition,
    pub knowledge: Knowledge,
    /// Set when an item projection failed; the next ledger write under
    /// the write lock reconciles `state_index` against the rows.
    pub projection_dirty: ProjectionDirty,
    write: Arc<Mutex<()>>,
}

impl OpenBrain {
    pub async fn write_lock(&self) -> OwnedMutexGuard<()> {
        self.write.clone().lock_owned().await
    }
}

/// One attachment in a session: an exact brain or a prefix subscription
/// (`plan/` — every partition under it, including ones created later),
/// with an optional per-attach window override in days (`None` = the
/// manifest default; `Some(None)` = unbounded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub spec: NameSpec,
    pub window: Option<Option<u32>>,
}

/// A transport session's attach state (§8): a DEFAULT scope, not an
/// isolation guarantee — explicit args always override.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub attachments: Vec<Attachment>,
    pub write_target: Option<BrainName>,
    pub last_seen: Option<Instant>,
}

impl Session {
    /// Is `name` inside this session's scope (exactly attached, or under
    /// an attached prefix)?
    pub fn covers(&self, name: &BrainName) -> bool {
        self.attachments.iter().any(|a| a.spec.covers(name))
    }

    /// The window override that applies to `name`: an exact attachment
    /// wins over a covering prefix.
    pub fn window_for(&self, name: &BrainName) -> Option<Option<u32>> {
        let exact = self
            .attachments
            .iter()
            .find(|a| matches!(&a.spec, NameSpec::Exact(n) if n == name));
        let prefix = self
            .attachments
            .iter()
            .find(|a| matches!(&a.spec, NameSpec::Prefix(_)) && a.spec.covers(name));
        exact.or(prefix).and_then(|a| a.window)
    }
}

pub struct AppState {
    pub home: BraindHome,
    pub config: Config,
    pub catalog: Catalog,
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
    pub projector: Projector,
    /// This host's origin: canonical names are `origin/<local name>`.
    pub origin: HostOrigin,
    open: RwLock<HashMap<BrainName, Arc<OpenBrain>>>,
    sessions: std::sync::Mutex<HashMap<String, Session>>,
}

fn resolve_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.is_empty() {
            return h;
        }
    }
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}

/// Squash an environment value (a hostname like `Onyx.local`, a user like
/// `C.Zakian`) into a valid name segment: lowercase, `[a-z0-9_-]`, no
/// leading punctuation. Explicit config bypasses this and must validate.
fn segmentize(raw: &str) -> String {
    let mut out: String = raw
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.starts_with(['-', '_']) {
        out.remove(0);
    }
    out.truncate(brain_core::name::MAX_SEGMENT_LEN);
    if out.is_empty() {
        "unknown".to_string()
    } else {
        out
    }
}

fn resolve_origin(config: &Config) -> Result<HostOrigin, StoreError> {
    let user = match &config.origin.user {
        Some(u) => u.clone(),
        None => segmentize(&std::env::var("USER").unwrap_or_default()),
    };
    let host = match &config.origin.host {
        Some(h) => h.clone(),
        None => segmentize(&resolve_hostname()),
    };
    Ok(HostOrigin::new(&user, &host)?)
}

impl AppState {
    pub fn open(
        home: BraindHome,
        config: Config,
        embedder: Arc<dyn Embedder>,
        encoder: Arc<dyn LateInteractionEncoder>,
    ) -> Result<Arc<Self>, StoreError> {
        let origin = resolve_origin(&config)?;
        let catalog = Catalog::open(&home.catalog_path())?;
        // The catalog is a rebuildable index: refresh it at startup so
        // copied-in partitions are attachable without a manual rescan.
        catalog.rescan(&home.brains_dir())?;
        let projector = Projector {
            embedder: embedder.clone(),
            encoder: encoder.clone(),
        };
        Ok(Arc::new(AppState {
            home,
            config,
            catalog,
            embedder,
            encoder,
            projector,
            origin,
            open: RwLock::new(HashMap::new()),
            sessions: std::sync::Mutex::new(HashMap::new()),
        }))
    }

    /// The shared handle for a brain, opening (and healing) it on first
    /// use. `name` is LOCAL (callers localize canonical names against
    /// `self.origin` first). Model-pin mismatches refuse at this seam
    /// (§12: one model pin per host; the fix will be `braind reembed`, P6).
    pub async fn brain(&self, name: &BrainName) -> Result<Arc<OpenBrain>, StoreError> {
        if let Some(b) = self.open.read().await.get(name) {
            return Ok(b.clone());
        }
        // Opens are serialized under the map's WRITE lock (and so are
        // deletes): an opener can never race a delete into caching a
        // handle for a removed directory.
        let mut open = self.open.write().await;
        if let Some(b) = open.get(name) {
            return Ok(b.clone());
        }
        let dir = self.home.brain_dir(name);
        // A reembed caught mid-swap has moved the live tables aside:
        // opening now would create EMPTY tables in their place.
        if dir.join(crate::reembed::REEMBED_OLD).exists() {
            return Err(StoreError::InvalidManifest {
                path: dir.display().to_string(),
                detail: format!(
                    "an interrupted `braind reembed` left {} — run `braind reembed {name}` (daemon stopped) to finish it",
                    crate::reembed::REEMBED_OLD
                ),
            });
        }
        let partition = Partition::open(&dir)?;
        let manifest = partition.manifest()?;
        // The COMPLETE model pin must match (§12): same model name with a
        // different revision would silently mix incompatible embeddings;
        // a different dim would fail every operation confusingly later.
        let host = self.embedder.id();
        if manifest.model != host.model
            || manifest.model_revision != host.revision
            || manifest.model_dim != host.dim
        {
            return Err(StoreError::InvalidManifest {
                path: dir.display().to_string(),
                detail: format!(
                    "model pin mismatch: partition has {}@{} dim {}, host pin is {}@{} dim {} — rebuild it under the host model with `braind reembed {name}` (daemon stopped)",
                    manifest.model,
                    manifest.model_revision,
                    manifest.model_dim,
                    host.model,
                    host.revision,
                    host.dim
                ),
            });
        }
        let canonical = name.canonical(&manifest.origin)?;
        let knowledge =
            Knowledge::open_or_create(&partition.lance_dir(), manifest.model_dim).await?;
        heal(&partition, &knowledge).await?;
        // The ledger's projections are a derived index (§6): reconcile them
        // against the rows by description hash so a crash or embed failure
        // mid-projection heals here. An embed outage must not refuse the
        // open — the brain stays readable and the next write retries.
        let projection_dirty = ProjectionDirty::default();
        match self.projector.reconcile(&partition, &knowledge).await {
            Ok(r) => {
                if r.changed > 0 {
                    tracing::info!(brain = %name, changed = r.changed, "reconciled row projections");
                }
                if r.failed > 0 {
                    tracing::warn!(brain = %name, failed = r.failed, "some row projections still deferred");
                    projection_dirty.mark();
                }
            }
            Err(e) => {
                tracing::warn!(brain = %name, error = %e, "projection reconcile failed at open; deferred");
                projection_dirty.mark();
            }
        }
        let brain = Arc::new(OpenBrain {
            name: name.clone(),
            canonical,
            partition,
            knowledge,
            projection_dirty,
            write: Arc::new(Mutex::new(())),
        });
        open.insert(name.clone(), brain.clone());
        Ok(brain)
    }

    /// Create-and-open (attach {create: true}), stamping this host's
    /// origin. Nested names create their namespace directories; a parent
    /// that is itself a partition is untouched (interior nodes, §2).
    pub async fn create_brain(
        &self,
        name: &BrainName,
        description: &str,
    ) -> Result<Arc<OpenBrain>, StoreError> {
        // A name too deep to carry the origin prefix could never be cited
        // canonically: refuse it before anything is created.
        name.canonical(&self.origin)?;
        let dir = self.home.brain_dir(name);
        let id = self.embedder.id();
        let manifest = Manifest {
            brain: name.clone(),
            description: description.to_string(),
            origin: self.origin.clone(),
            model: id.model.clone(),
            model_revision: id.revision.clone(),
            model_dim: id.dim,
            pinned: false,
            default_window_days: None,
            created_at: chrono::Utc::now(),
        };
        Partition::create(&dir, &manifest)?;
        self.catalog.rescan(&self.home.brains_dir())?;
        self.brain(name).await
    }

    /// Retire a partition (§8 `delete`): drop the shared handles, remove
    /// ITS OWN stores, update the catalog. An interior node's children
    /// survive — only `state.sqlite` and `knowledge.lance/` go; the
    /// directory itself is removed only once it is empty.
    pub async fn delete_brain(&self, name: &BrainName) -> Result<(), StoreError> {
        let dir = self.home.brain_dir(name);
        if !dir.join(STATE_DB).is_file() {
            return Err(StoreError::BrainNotFound(name.to_string()));
        }
        // Hold the map's write lock across removal + fs delete: a
        // concurrent open serializes behind us and fails cleanly on the
        // missing store instead of caching a deleted partition.
        // In-flight operations on already-shared Arc handles fail benignly
        // (POSIX keeps their open fds valid until dropped).
        let mut open = self.open.write().await;
        open.remove(name);
        // Detach it from every session so a stale default scope can't
        // resurrect the name. Prefix subscriptions stay: they cover
        // whatever exists, and this no longer does.
        {
            let mut sessions = self.sessions.lock().unwrap();
            for s in sessions.values_mut() {
                s.attachments
                    .retain(|a| !matches!(&a.spec, NameSpec::Exact(n) if n == name));
                if s.write_target.as_ref() == Some(name) {
                    s.write_target = None;
                }
            }
        }
        for f in [
            STATE_DB.to_string(),
            format!("{STATE_DB}-wal"),
            format!("{STATE_DB}-shm"),
        ] {
            match std::fs::remove_file(dir.join(&f)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        let lance = dir.join(LANCE_DIR);
        if lance.is_dir() {
            std::fs::remove_dir_all(&lance)?;
        }
        // Remove the directory only if nothing (no child partition, no
        // namespace) lives under it.
        if std::fs::read_dir(&dir)?.next().is_none() {
            std::fs::remove_dir(&dir)?;
        }
        self.catalog.rescan(&self.home.brains_dir())?;
        drop(open);
        Ok(())
    }

    // ── sessions (transport-keyed default scope, §8) ────────────────────

    pub fn session(&self, id: &str) -> Session {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions);
        sessions
            .get_mut(id)
            .map(|s| {
                s.last_seen = Some(Instant::now());
                s.clone()
            })
            .unwrap_or_default()
    }

    pub fn update_session(&self, id: &str, f: impl FnOnce(&mut Session)) -> Session {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions);
        let s = sessions.entry(id.to_string()).or_default();
        f(s);
        s.last_seen = Some(Instant::now());
        s.clone()
    }

    fn expire_locked(&self, sessions: &mut HashMap<String, Session>) {
        let ttl = Duration::from_secs(self.config.daemon.session_ttl_secs);
        sessions.retain(|_, s| s.last_seen.is_none_or(|t| t.elapsed() < ttl));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_values_squash_into_segments() {
        assert_eq!(segmentize("Onyx.local"), "onyx-local");
        assert_eq!(segmentize("C.Zakian"), "c-zakian");
        assert_eq!(segmentize("--weird"), "weird");
        assert_eq!(segmentize(""), "unknown");
        assert!(brain_core::name::valid_segment(&segmentize(
            "MY_HOST-01.corp"
        )));
    }

    #[test]
    fn session_scope_covers_exact_and_prefix() {
        let n = |s: &str| BrainName::parse(s).unwrap();
        let s = Session {
            attachments: vec![
                Attachment {
                    spec: NameSpec::parse("plan/").unwrap(),
                    window: Some(Some(7)),
                },
                Attachment {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: Some(None),
                },
            ],
            ..Default::default()
        };
        assert!(s.covers(&n("plan/bar")));
        assert!(s.covers(&n("plan")));
        assert!(!s.covers(&n("planning")));
        // Exact wins over the covering prefix.
        assert_eq!(s.window_for(&n("plan/foo")), Some(None));
        assert_eq!(s.window_for(&n("plan/bar")), Some(Some(7)));
        assert_eq!(s.window_for(&n("skills")), None);
    }
}
