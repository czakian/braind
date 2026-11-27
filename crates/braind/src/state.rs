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
use brain_store::{
    heal, AttachmentState, BraindHome, Catalog, Knowledge, Manifest, Partition, Registry,
    RestoredSession, StoreError,
};
use chrono::{DateTime, Utc};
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
/// isolation guarantee — explicit args always override. Durable via
/// the registry (R2): every mutation write-throughs to `session_state`
/// before the in-memory clone is returned, and `AppState::open`
/// rehydrates the live sessions. The label fields mirror the R1
/// `agents` row — self-described provenance, populated at rehydration
/// (the intake surface is R3); a legacy unregistered session has them
/// all `None` and behaves exactly as before R2.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub attachments: Vec<Attachment>,
    pub write_target: Option<BrainName>,
    pub agent_id: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub harness_session: Option<String>,
    pub cwd: Option<String>,
    pub persona: Option<String>,
    pub parent_agent_id: Option<String>,
    pub subscriptions: Vec<String>,
    /// Opaque delivery cursor (semantics owned by item 8); carried so
    /// a full-row write-through never wipes it.
    pub cursor_blob: Option<Vec<u8>>,
    /// Wall-clock activity truth (persisted; TTL compares against it).
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Monotonic cache of the last touch; never persisted.
    pub last_seen: Option<Instant>,
}

/// How a session id stands against the durable registry: `Live` is in
/// memory (rehydrated or active), `Expired` has a retained registry
/// row past the session TTL (the loud rebuild signal — its state was
/// NOT restored as a silent default), `NeverSeen` has no row at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreStatus {
    Live,
    Expired,
    NeverSeen,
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

/// A restored session's last activity: the LATEST of its agent
/// heartbeat and its last state write (the registry prune rule), so a
/// write-through refresh counts as activity even before R3 heartbeats.
fn restored_activity(r: &RestoredSession) -> Option<DateTime<Utc>> {
    let hb = r.agent.as_ref().map(|a| a.last_heartbeat_at);
    let up = r.state.as_ref().map(|s| s.updated_at);
    hb.into_iter().chain(up).max()
}

/// Live = not ended AND last activity younger than the session TTL at
/// `now` (wall clock — the persisted truth across a restart).
fn restored_is_live(r: &RestoredSession, now: DateTime<Utc>, ttl: Duration) -> bool {
    if r.agent.as_ref().is_some_and(|a| a.ended_at.is_some()) {
        return false;
    }
    restored_activity(r).is_some_and(|t| {
        now.signed_duration_since(t)
            < chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::MAX)
    })
}

fn session_from_restored(r: &RestoredSession) -> Session {
    let mut s = Session {
        last_heartbeat_at: restored_activity(r),
        ..Default::default()
    };
    if let Some(a) = &r.agent {
        s.agent_id = Some(a.agent_id.clone());
        s.harness = a.harness.clone();
        s.model = a.model.clone();
        s.harness_session = a.harness_session.clone();
        s.cwd = a.cwd.clone();
        s.persona = a.persona.clone();
        s.parent_agent_id = a.parent_agent_id.clone();
    }
    if let Some(st) = &r.state {
        s.attachments = st
            .attachments
            .iter()
            .map(|a| Attachment {
                spec: a.spec.clone(),
                window: a.window,
            })
            .collect();
        s.write_target = st.write_target.clone();
        s.subscriptions = st.subscriptions.clone();
        s.cursor_blob = st.cursor_blob.clone();
    }
    s
}

pub struct AppState {
    pub home: BraindHome,
    pub config: Config,
    pub catalog: Catalog,
    /// The durable session registry (R1 store, R2 wiring): sessions
    /// write-through here and rehydrate from here at open.
    pub registry: Registry,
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
        // The registry is authoritative (never self-healed): prune at
        // the session TTL, then rehydrate only the live sessions.
        // Expired rows stay retained (expired vs never-seen stays
        // distinguishable via `restore_status`) and are named loudly.
        let registry = Registry::open(&home.registry_path())?;
        let now = Utc::now();
        let ttl = Duration::from_secs(config.daemon.session_ttl_secs);
        let pruned = registry.prune(now, ttl)?;
        if pruned != Default::default() {
            tracing::info!(?pruned, "pruned registry at open");
        }
        let mut sessions = HashMap::new();
        for restored in registry.restore_all()? {
            if restored_is_live(&restored, now, ttl) {
                sessions.insert(
                    restored.session_id.clone(),
                    session_from_restored(&restored),
                );
            } else {
                tracing::warn!(
                    session = %restored.session_id,
                    "session expired before restart; not rehydrated (rebuild by re-attaching)"
                );
            }
        }
        if !sessions.is_empty() {
            tracing::info!(count = sessions.len(), "rehydrated live sessions");
        }
        let projector = Projector {
            embedder: embedder.clone(),
            encoder: encoder.clone(),
        };
        Ok(Arc::new(AppState {
            home,
            config,
            catalog,
            registry,
            embedder,
            encoder,
            projector,
            origin,
            open: RwLock::new(HashMap::new()),
            sessions: std::sync::Mutex::new(sessions),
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
        // whatever exists, and this no longer does. Every changed
        // session write-throughs under the sessions lock — a cleared
        // write_target must not resurrect after a restart (R2).
        {
            let mut sessions = self.sessions.lock().unwrap();
            for (id, s) in sessions.iter_mut() {
                let before = (s.attachments.len(), s.write_target.clone());
                s.attachments
                    .retain(|a| !matches!(&a.spec, NameSpec::Exact(n) if n == name));
                if s.write_target.as_ref() == Some(name) {
                    s.write_target = None;
                }
                if (s.attachments.len(), s.write_target.clone()) != before {
                    // Not session activity: keep the stored activity
                    // time and skip the agent heartbeat.
                    let updated_at = s.last_heartbeat_at.unwrap_or_else(Utc::now);
                    self.persist(id, s, updated_at, false);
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
        let now = Utc::now();
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, now);
        // An unknown id returns a default WITHOUT inserting or
        // persisting one — a never-seen session stays never-seen in
        // the registry, never a fabricated row.
        let Some(s) = sessions.get_mut(id) else {
            return Session::default();
        };
        s.last_seen = Some(Instant::now());
        s.last_heartbeat_at = Some(now);
        self.persist(id, s, now, true);
        s.clone()
    }

    pub fn update_session(&self, id: &str, f: impl FnOnce(&mut Session)) -> Session {
        let now = Utc::now();
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, now);
        let s = sessions.entry(id.to_string()).or_default();
        f(s);
        s.last_seen = Some(Instant::now());
        s.last_heartbeat_at = Some(now);
        self.persist(id, s, now, true);
        s.clone()
    }

    /// Write-through one session to the registry. Callers hold the
    /// sessions lock, so the SQL row commits before the in-memory
    /// clone is returned and no stale clone can overwrite a newer
    /// row. A persist failure is logged loudly — the in-memory map
    /// stays authoritative for this daemon's life (session() and
    /// update_session() are infallible at every call site).
    fn persist(&self, id: &str, s: &Session, updated_at: DateTime<Utc>, heartbeat: bool) {
        let stored = brain_store::SessionState {
            session_id: id.to_string(),
            attachments: s
                .attachments
                .iter()
                .map(|a| AttachmentState {
                    spec: a.spec.clone(),
                    window: a.window,
                })
                .collect(),
            write_target: s.write_target.clone(),
            subscriptions: s.subscriptions.clone(),
            cursor_blob: s.cursor_blob.clone(),
            updated_at,
        };
        if let Err(e) = self.registry.upsert_state(&stored) {
            tracing::error!(session = %id, error = %e, "session write-through failed");
            return;
        }
        if heartbeat {
            if let Some(agent) = &s.agent_id {
                match self.registry.heartbeat(agent, updated_at) {
                    Ok(_) => {}
                    Err(e) => {
                        tracing::error!(session = %id, error = %e, "agent heartbeat failed")
                    }
                }
            }
        }
    }

    /// Expired vs never-seen vs live, against the retained registry
    /// rows — the loud rebuild signal for a restarted client.
    pub fn restore_status(&self, id: &str) -> RestoreStatus {
        {
            let mut sessions = self.sessions.lock().unwrap();
            self.expire_locked(&mut sessions, Utc::now());
            if sessions.contains_key(id) {
                return RestoreStatus::Live;
            }
        }
        match self.registry.restore(id) {
            Ok(Some(_)) => RestoreStatus::Expired,
            Ok(None) => RestoreStatus::NeverSeen,
            Err(e) => {
                tracing::error!(session = %id, error = %e, "registry restore failed");
                RestoreStatus::NeverSeen
            }
        }
    }

    /// Wall-clock expiry: the persisted `last_heartbeat_at` against
    /// the session TTL. Dropping from memory never deletes the
    /// registry row (retention is prune's job), so an expired id
    /// stays distinguishable from a never-seen one.
    fn expire_locked(&self, sessions: &mut HashMap<String, Session>, now: DateTime<Utc>) {
        let ttl =
            chrono::Duration::from_std(Duration::from_secs(self.config.daemon.session_ttl_secs))
                .unwrap_or(chrono::Duration::MAX);
        sessions.retain(|_, s| {
            s.last_heartbeat_at
                .is_none_or(|t| now.signed_duration_since(t) < ttl)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_embed::hash_embed::HashEmbedder;
    use brain_store::{RegisterAgent, SessionState as StoredState};

    fn open_state(home: &std::path::Path) -> Arc<AppState> {
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
    }

    fn attach_alpha(s: &mut Session) {
        s.attachments = vec![
            Attachment {
                spec: NameSpec::parse("plan/").unwrap(),
                window: Some(None),
            },
            Attachment {
                spec: NameSpec::parse("plan/foo").unwrap(),
                window: Some(Some(7)),
            },
            Attachment {
                spec: NameSpec::parse("toolbox").unwrap(),
                window: None,
            },
        ];
        s.write_target = Some(BrainName::parse("plan/foo").unwrap());
        s.subscriptions = vec!["bus/".into()];
        s.cursor_blob = Some(vec![9, 8, 7]);
    }

    // (d) A legacy unregistered session (no agent row, no labels)
    // persists and rehydrates exactly — incl. the window triple-state.
    #[test]
    fn legacy_session_write_through_survives_reopen() {
        let home = tempfile::tempdir().unwrap();
        {
            let st = open_state(home.path());
            st.update_session("sess-a", attach_alpha);
            // Write-through committed BEFORE the clone returned: the
            // registry row is already readable, agent-less.
            let r = st.registry.restore("sess-a").unwrap().expect("row exists");
            assert!(r.agent.is_none(), "legacy session has no agent row");
            assert_eq!(
                r.state.unwrap().write_target,
                Some(BrainName::parse("plan/foo").unwrap())
            );
        }
        let st = open_state(home.path());
        let s = st.session("sess-a");
        assert_eq!(s.attachments.len(), 3);
        assert_eq!(
            s.window_for(&BrainName::parse("plan/foo").unwrap()),
            Some(Some(7))
        );
        assert_eq!(
            s.window_for(&BrainName::parse("plan/bar").unwrap()),
            Some(None)
        );
        assert_eq!(s.window_for(&BrainName::parse("toolbox").unwrap()), None);
        assert_eq!(s.write_target, Some(BrainName::parse("plan/foo").unwrap()));
        assert_eq!(s.subscriptions, ["bus/"]);
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
        assert!(s.agent_id.is_none() && s.cwd.is_none());
        assert_eq!(st.restore_status("sess-a"), RestoreStatus::Live);
        // A read of an unknown id fabricates no row.
        let _ = st.session("ghost");
        assert_eq!(st.restore_status("ghost"), RestoreStatus::NeverSeen);
        assert!(st.registry.restore("ghost").unwrap().is_none());
    }

    // (c) Activity older than the TTL is not rehydrated; the retained
    // row reports Expired, never a silent default with the old target.
    #[test]
    fn expired_session_is_not_rehydrated_and_reports_expired() {
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            reg.upsert_state(&StoredState {
                session_id: "sess-old".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("plan/foo").unwrap()),
                subscriptions: vec![],
                cursor_blob: None,
                updated_at: old,
            })
            .unwrap();
        }
        let st = open_state(home.path());
        let s = st.session("sess-old");
        assert!(s.attachments.is_empty() && s.write_target.is_none());
        assert_eq!(st.restore_status("sess-old"), RestoreStatus::Expired);
        assert_eq!(st.restore_status("never-seen"), RestoreStatus::NeverSeen);
    }

    // A registered agent's labels rehydrate with its state; an ended
    // agent is not live even with a fresh state write.
    #[test]
    fn registered_labels_rehydrate_and_ended_agent_stays_dead() {
        let home = tempfile::tempdir().unwrap();
        let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
        let now = Utc::now();
        let live = reg
            .register(
                &RegisterAgent {
                    session_id: "sess-live".into(),
                    harness: Some("muse".into()),
                    cwd: Some("/repo".into()),
                    persona: Some("personas:x".into()),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        let dead = reg
            .register(
                &RegisterAgent {
                    session_id: "sess-dead".into(),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        reg.end(&dead, now).unwrap();
        for id in ["sess-live", "sess-dead"] {
            reg.upsert_state(&StoredState {
                session_id: id.into(),
                attachments: vec![],
                write_target: Some(BrainName::parse("toolbox").unwrap()),
                subscriptions: vec![],
                cursor_blob: None,
                updated_at: now,
            })
            .unwrap();
        }
        drop(reg);
        let st = open_state(home.path());
        let s = st.session("sess-live");
        assert_eq!(s.agent_id.as_deref(), Some(live.as_str()));
        assert_eq!(s.harness.as_deref(), Some("muse"));
        assert_eq!(s.cwd.as_deref(), Some("/repo"));
        assert_eq!(s.write_target, Some(BrainName::parse("toolbox").unwrap()));
        assert_eq!(st.restore_status("sess-dead"), RestoreStatus::Expired);
        assert!(st.session("sess-dead").write_target.is_none());
    }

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
