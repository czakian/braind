//! Shared daemon state (DESIGN-v1 §8): one set of partition handles per
//! host, sessions keyed to the MCP transport session id.
//!
//! Partitions load once and are shared — every read and write flows
//! through the same handles, so writes are read-after-write visible to
//! all sessions on the host with no invalidation protocol (§2).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brain_embed::{Embedder, LateInteractionEncoder};
use brain_store::{heal, BraindHome, Catalog, Knowledge, Manifest, Partition, Scope, StoreError};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

use crate::config::Config;
use crate::projection::{ProjectionDirty, Projector};

/// One open brain: the shared handles plus the per-brain write mutex —
/// writer exclusion is in-process because the daemon is the only writer
/// on the host (§2).
pub struct OpenBrain {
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

/// A transport session's attach state (§8): a DEFAULT scope, not an
/// isolation guarantee — explicit args always override.
#[derive(Debug, Clone, Default)]
pub struct Session {
    /// (brain, per-attach window override in days; None = manifest default).
    pub brains: Vec<(String, Option<Option<u32>>)>,
    pub write_target: Option<String>,
    pub last_seen: Option<Instant>,
}

pub struct AppState {
    pub home: BraindHome,
    pub config: Config,
    pub catalog: Catalog,
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
    pub projector: Projector,
    pub hostname: String,
    open: RwLock<HashMap<String, Arc<OpenBrain>>>,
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

impl AppState {
    pub fn open(
        home: BraindHome,
        config: Config,
        embedder: Arc<dyn Embedder>,
        encoder: Arc<dyn LateInteractionEncoder>,
    ) -> Result<Arc<Self>, StoreError> {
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
            hostname: resolve_hostname(),
            open: RwLock::new(HashMap::new()),
            sessions: std::sync::Mutex::new(HashMap::new()),
        }))
    }

    /// The shared handle for a brain, opening (and healing) it on first
    /// use. Model-pin mismatches refuse at this seam (§11: one model pin
    /// per host; the fix is `braind reembed`).
    pub async fn brain(&self, name: &str) -> Result<Arc<OpenBrain>, StoreError> {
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
        let dir = self.home.brain_dir(name)?;
        let partition = Partition::open(&dir)?;
        let manifest = partition.manifest()?;
        // The COMPLETE model pin must match (§11): same model name with a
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
                    "model pin mismatch: partition has {}@{} dim {}, host pin is {}@{} dim {} — run `braind reembed {name}`",
                    manifest.model,
                    manifest.model_revision,
                    manifest.model_dim,
                    host.model,
                    host.revision,
                    host.dim
                ),
            });
        }
        let knowledge =
            Knowledge::open_or_create(&partition.lance_dir(), manifest.model_dim).await?;
        heal(&partition, &knowledge).await?;
        // The ledger's projections are a derived index (§6): reconcile them
        // against the rows by description hash so a crash or embed failure
        // mid-projection heals here. An embed outage must not refuse the
        // open — the brain stays readable and the next write retries.
        let projection_dirty = ProjectionDirty::default();
        match self.projector.reconcile(&partition, &knowledge).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(brain = name, changed = n, "reconciled item projections"),
            Err(e) => {
                tracing::warn!(brain = name, error = %e, "projection reconcile failed at open; deferred");
                projection_dirty.mark();
            }
        }
        let brain = Arc::new(OpenBrain {
            partition,
            knowledge,
            projection_dirty,
            write: Arc::new(Mutex::new(())),
        });
        open.insert(name.to_string(), brain.clone());
        Ok(brain)
    }

    /// Create-and-open (attach {create: true}).
    pub async fn create_brain(
        &self,
        name: &str,
        scope: Scope,
        description: &str,
        parent: Option<String>,
    ) -> Result<Arc<OpenBrain>, StoreError> {
        let dir = self.home.brain_dir(name)?;
        let id = self.embedder.id();
        let manifest = Manifest {
            brain: name.to_string(),
            description: description.to_string(),
            scope,
            parent,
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
    /// the directory, update the catalog.
    pub async fn delete_brain(&self, name: &str) -> Result<(), StoreError> {
        let dir = self.home.brain_dir(name)?;
        if !dir.join(brain_store::partition::STATE_DB).is_file() {
            return Err(StoreError::BrainNotFound(name.to_string()));
        }
        // Hold the map's write lock across removal + fs delete: a
        // concurrent open serializes behind us and fails cleanly on the
        // missing directory instead of caching a deleted partition.
        // In-flight operations on already-shared Arc handles fail benignly
        // (POSIX keeps their open fds valid until dropped).
        let mut open = self.open.write().await;
        open.remove(name);
        // Detach it from every session so a stale default scope can't
        // resurrect the name.
        {
            let mut sessions = self.sessions.lock().unwrap();
            for s in sessions.values_mut() {
                s.brains.retain(|(b, _)| b != name);
                if s.write_target.as_deref() == Some(name) {
                    s.write_target = None;
                }
            }
        }
        std::fs::remove_dir_all(&dir)?;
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
