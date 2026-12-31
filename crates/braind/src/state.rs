//! Shared daemon state (DESIGN-v1 §8): one set of partition handles per
//! host, sessions keyed to the MCP transport session id.
//!
//! Partitions load once and are shared — every read and write flows
//! through the same handles, so writes are read-after-write visible to
//! all sessions on the host with no invalidation protocol (§2).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use brain_core::{BrainName, HostOrigin, NameSpec};
use brain_embed::{Embedder, LateInteractionEncoder};
use brain_store::partition::{PartitionKind, LANCE_DIR, STATE_DB};
use brain_store::{
    heal, AttachmentState, BraindHome, Catalog, Knowledge, Manifest, Partition, RegisterAgent,
    Registry, RestoredSession, StoreError,
};
use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

use crate::config::Config;
use crate::projection::{ProjectionDirty, Projector};

#[cfg(test)]
type AfterClassifyPause = std::collections::BTreeMap<
    String,
    (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ),
>;

#[cfg(test)]
static AFTER_CLASSIFY_PAUSE: std::sync::Mutex<AfterClassifyPause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one brain's next `delete_brain`,
/// fired after its on-disk kind is classified and before the
/// open map's write guard is taken (64a6 F2); keyed BY BRAIN
/// NAME so parallel tests deleting other brains cannot
/// interfere. Returns (fires once paused, release to resume).
#[cfg(test)]
fn install_after_classify_pause(
    brain: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = AFTER_CLASSIFY_PAUSE
        .lock()
        .unwrap()
        .insert(brain.to_string(), (paused_tx, resume_rx));
    assert!(
        prior.is_none(),
        "an after-classify pause is already installed for {brain}"
    );
    (paused_rx, resume_tx)
}

/// One-shot test seam: pause one named brain's delete between
/// classification and the open-map write guard, so a test can
/// retire and RECREATE the partition in between (64a6 F2).
#[cfg(test)]
async fn run_after_classify_pause(brain: &BrainName) {
    let pair = AFTER_CLASSIFY_PAUSE
        .lock()
        .unwrap()
        .remove(&brain.to_string());
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

#[cfg(test)]
static BEFORE_COMPACTION_PAUSE: std::sync::Mutex<AfterClassifyPause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// One-shot test seam: hold one named brain's open where its tables are
/// compacted, standing in for a backlog that takes minutes.
#[cfg(test)]
async fn run_before_compaction_pause(brain: &BrainName) {
    let pair = BEFORE_COMPACTION_PAUSE
        .lock()
        .unwrap()
        .remove(&brain.to_string());
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

/// One on-disk partition classification for the delete gate
/// (64a6 F1/F2): the proven kind, the file-bound identity the
/// kind decision belongs to, and the preserved failure when a
/// partition open or its kind keys could not be read.
struct DiskPartition {
    kind: Option<PartitionKind>,
    identity: Option<String>,
    identity_error: Option<String>,
    open_error: Option<String>,
    broken_kind: Option<String>,
}

impl DiskPartition {
    /// The refusal this classification imposes on a delete, if
    /// any. Deletion requires POSITIVE proof from successful
    /// reads (64a6 turn-2 F1/F2): a proven kind AND a bound
    /// file identity. Broken kind keys, an indeterminate kind
    /// (the open failed and the read-only manifest lookup
    /// returned nothing — two failed reads never compose into
    /// authorization), an unreadable identity, or a proven
    /// bundle/space that cannot be opened for its closeout
    /// gate all refuse. Only a positively classified
    /// partition — proven plain included, even under an open
    /// failure — imposes none.
    fn refusal(&self, name: &BrainName) -> Option<StoreError> {
        if let Some(broken) = &self.broken_kind {
            return Some(StoreError::CloseoutRefused {
                brain: name.to_string(),
                detail: format!("partition kind cannot be established: {broken}"),
            });
        }
        if self.kind.is_none() {
            return Some(StoreError::CloseoutRefused {
                brain: name.to_string(),
                detail: format!(
                    "partition kind cannot be established: open failed ({}) and \
                     the read-only manifest lookup returned no kind",
                    self.open_error.as_deref().unwrap_or("unknown")
                ),
            });
        }
        if let Some(err) = &self.identity_error {
            return Some(StoreError::CloseoutRefused {
                brain: name.to_string(),
                detail: format!("partition identity cannot be established: {err}"),
            });
        }
        if self.identity.is_none() {
            return Some(StoreError::CloseoutRefused {
                brain: name.to_string(),
                detail: "partition identity cannot be established: no readable \
                         bus_source_id or legacy created_at identity"
                    .into(),
            });
        }
        if let (Some(err), Some(kind)) = (&self.open_error, &self.kind) {
            if *kind != PartitionKind::Plain {
                return Some(StoreError::CloseoutRefused {
                    brain: name.to_string(),
                    detail: format!(
                        "partition kind is {kind:?} but the partition cannot be opened \
                         for closeout: {err}"
                    ),
                });
            }
        }
        None
    }

    /// Whether `other` still describes the SAME partition file
    /// this classification was taken from: same proven kind,
    /// and the SAME bound identity. A missing initial identity
    /// matches nothing (64a6 turn-2 F2) — absence on either
    /// side is never a match, so a same-kind replacement can
    /// never be unlinked by a delete issued against its
    /// predecessor.
    fn same_partition(&self, other: &DiskPartition) -> bool {
        if self.kind != other.kind {
            return false;
        }
        match (&self.identity, &other.identity) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
}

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
    /// Set when a write stored a chunk without a dense vector; the next
    /// write under the write lock re-embeds what is missing.
    pub unembedded_dirty: ProjectionDirty,
    write: Arc<Mutex<()>>,
}

impl OpenBrain {
    pub async fn write_lock(&self) -> OwnedMutexGuard<()> {
        let guard = self.write.clone().lock_owned().await;
        // A publication whose request was dropped still runs to completion;
        // what it writes must be visible before this writer reads.
        self.knowledge.settled().await;
        guard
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
/// and by the attach `agent` intake (R3); a legacy unregistered
/// session has them all `None` and behaves exactly as before R2.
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
    /// N2 opt-in explicit role identity (distinct from shareable persona).
    pub role: Option<String>,
    pub role_generation: Option<u64>,
    /// N3 eager wake registration (in-memory routing, not persisted scope).
    pub wake_capable: bool,
    /// Owning stream generation (in-memory only, never persisted):
    /// claimed atomically with wake_capable at Register, so a dying
    /// pump cannot clear a newer stream's capability.
    pub stream_generation: u64,
    pub wake_adapter: Option<String>,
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

/// One roster entry (R3): a registered agent's labels, its derived
/// presence at the roster's `now`, and its durable session scope.
/// Legacy unregistered sessions never appear — the roster is the
/// registered agents' projection, stale and ended included (as
/// `present: false`) until retention prunes their rows.
#[derive(Debug, Clone)]
pub struct RosterEntry {
    pub agent: brain_store::AgentRow,
    pub present: bool,
    pub attachments: Vec<Attachment>,
    pub write_target: Option<BrainName>,
    pub subscriptions: Vec<String>,
    /// N2 role -> presence surface (all bindings held by this agent).
    pub roles: Vec<brain_store::RoleBinding>,
    /// N3 wake capability + last outcome (A6 roster surface).
    pub wake_capable: bool,
    pub wake_adapter: Option<String>,
    pub wake_last_outcome: Option<String>,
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

/// Activity is monotonic (R1): a touch sampled behind the durable
/// timestamp — a backward clock adjustment, a delayed writer — never
/// moves a session's expiry earlier in memory than in SQLite.
fn next_activity(prior: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    prior.map_or(now, |p| p.max(now))
}

pub(crate) fn session_from_restored(r: &RestoredSession) -> Session {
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
    // Persisted fencing witness (survives binding expiry/takeover).
    s.role = r.role.clone();
    s.role_generation = r.role_generation;
    s
}

/// The rebuild seed from a durable row: recovery state (cursor,
/// subscriptions, agent labels) carries over, but the attach scope
/// (attachments + write target) does NOT — only what the resuming
/// request explicitly re-requests binds again.
fn rebuild_seed(r: &RestoredSession) -> Session {
    let mut s = session_from_restored(r);
    s.attachments.clear();
    s.write_target = None;
    s
}

fn stored_state(id: &str, s: &Session, updated_at: DateTime<Utc>) -> brain_store::SessionState {
    brain_store::SessionState {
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
    }
}

/// Append attempts one outbox sweep makes. A sweep runs before a
/// reply, so its work is bounded; rows past the bound go out in
/// later sweeps.
const OUTBOX_SWEEP_ATTEMPTS: usize = 512;

/// Row failures one report spells out; the rest are only counted.
const OUTBOX_FAILURE_SAMPLES: usize = 5;

/// Why one outbox row was not published.
#[derive(Debug, thiserror::Error)]
enum OutboxError {
    /// The target's rate caps refused the append.
    #[error("{0}")]
    RateLimited(StoreError),
    /// The target brain would not open.
    #[error("{0}")]
    TargetUnavailable(StoreError),
    /// Anything particular to this row.
    #[error("{0}")]
    Row(String),
}

/// Where a sweep that reached its attempt bound stopped: the source
/// it was reading and the last row it handled there.
struct OutboxResume {
    source: BrainName,
    after: Option<(String, String)>,
}

/// One publisher sweep's outcome (E3, item 26): what drained, what
/// is still unpublished across the open brains (with the oldest
/// row's age — the loud backlog signal), how many rows failed or
/// were passed over, and samples of why. A row is never dropped for
/// failing: it stays counted here until its target exists and
/// accepts the append.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutboxDrainReport {
    pub published: usize,
    /// Events the E4 archive sweep moved out of the live window
    /// across the open brains during this pass (moved, never deleted).
    pub archived: usize,
    pub unpublished: usize,
    pub oldest_unpublished_at: Option<String>,
    pub oldest_unpublished_age_secs: Option<i64>,
    /// Rows attempted and not published.
    pub failed: usize,
    /// Rows passed over without an attempt: their target had already
    /// refused in this sweep, by rate limit or by not opening.
    pub skipped: usize,
    /// The sweep reached its attempt bound with rows still to visit.
    pub deferred: bool,
    /// A few of the row failures, and every sweep-level error.
    pub failures: Vec<String>,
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
    /// Volatile bus delivery evidence (E5): per-session delivered /
    /// sent event slots for the `EventSource` ack law. Durable truth
    /// stays in the partitions' `bus_acks` rows + `cursor_blob`;
    /// losing this map (restart) only forces redelivery.
    bus_sessions: crate::bus::BusSessionRegistry,
    /// Set while an outbox sweep has rows left over its bound.
    outbox_resume: std::sync::Mutex<Option<OutboxResume>>,
    /// N1 group registry (volatile members/assignments; durable
    /// checkpoint/scope/generation in registry `group_state`).
    pub groups: std::sync::Mutex<Option<brain_store::GroupRegistry>>,
    /// Monotonic stream-generation source (in-memory only).
    next_stream_generation: std::sync::atomic::AtomicU64,
    /// N3 wake outcomes, kept separate from ack evidence (A6/A8).
    wake_outcomes: std::sync::Mutex<
        std::collections::HashMap<
            String,
            std::collections::VecDeque<crate::wake::WakeOutcomeRecord>,
        >,
    >,
}

impl AppState {
    pub fn record_wake_outcome(&self, session_id: &str, rec: crate::wake::WakeOutcomeRecord) {
        let mut map = self.wake_outcomes.lock().unwrap_or_else(|p| p.into_inner());
        let q = map.entry(session_id.to_string()).or_default();
        q.push_back(rec);
        while q.len() > 128 {
            q.pop_front();
        }
    }
    pub fn wake_outcomes_for(&self, session_id: &str) -> Vec<crate::wake::WakeOutcomeRecord> {
        self.wake_outcomes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(session_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }
    /// True when session holds a role whose generation is no longer current.
    pub fn role_fenced(&self, session_id: &str) -> bool {
        let s = self.session_snapshot(session_id);
        match (&s.role, s.role_generation, &s.agent_id) {
            (Some(role), Some(gen), Some(agent)) => self
                .registry
                .check_role_generation(role, agent, gen, Utc::now())
                .is_err(),
            _ => false,
        }
    }
    pub fn wake_eligible_for(&self, session_id: &str) -> bool {
        if self.config.bus.wake != crate::config::WakeMode::On {
            return false;
        }
        let s = self.session_snapshot(session_id);
        s.wake_capable && !self.role_fenced(session_id)
    }

    /// Claim the next stream generation for a session: the caller
    /// (a non-joined pump) owns the session's wake_capable until a
    /// newer Register claims a higher generation.
    pub fn claim_stream_generation(&self) -> u64 {
        self.next_stream_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    /// In-memory-only wake_capable clear on pump exit, gated on
    /// stream ownership: no persist (so no RoleFenced failure and no
    /// heartbeat bump), and a stale pump cannot clear a newer
    /// stream's capability.
    /// Returns true when this pump still owned the stream (and so
    /// may also disconnect group membership).
    pub fn clear_wake_capable_if_current(&self, session_id: &str, generation: u64) -> bool {
        let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = sessions.get_mut(session_id) {
            if s.stream_generation == generation && generation != 0 {
                s.wake_capable = false;
                return true;
            }
        }
        false
    }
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

pub(crate) fn resolve_origin(config: &Config) -> Result<HostOrigin, StoreError> {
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
                let mut sess = session_from_restored(&restored);
                if let Some(agent) = &restored.agent {
                    // Live-only: an expired binding never shadows a live one.
                    if let Some(b) = registry.role_for_agent_live(&agent.agent_id, now)? {
                        sess.role = Some(b.role.clone());
                        sess.role_generation = Some(b.claim_generation);
                        // Role_state is authoritative on rehydration.
                        if let Some(rs) = registry.role_state(&b.role)? {
                            sess.subscriptions = rs.subscriptions.clone();
                            sess.cursor_blob = rs.cursor_blob.clone();
                        }
                    }
                }
                sessions.insert(restored.session_id.clone(), sess);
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
            bus_sessions: crate::bus::BusSessionRegistry::default(),
            outbox_resume: std::sync::Mutex::new(None),
            groups: std::sync::Mutex::new(None),
            next_stream_generation: std::sync::atomic::AtomicU64::new(0),
            wake_outcomes: std::sync::Mutex::new(std::collections::HashMap::new()),
        }))
    }

    /// The shared handle for a brain, opening (and healing) it on first
    /// use. `name` is LOCAL (callers localize canonical names against
    /// `self.origin` first). Model-pin mismatches refuse at this seam
    /// (§12: one model pin per host; the fix will be `braind reembed`, P6).
    pub async fn brain(&self, name: &BrainName) -> Result<Arc<OpenBrain>, StoreError> {
        let (brain, fresh) = self.open_brain(name).await?;
        if fresh {
            // E3 (item 26): opening a brain is the crash-recovery
            // seam for its outbox — `AppState::open` itself opens no
            // brains (they load lazily here, right after `heal`), so
            // a freshly opened brain drains before its first caller
            // proceeds. The drain never fails the open: backlog is
            // reported, not fatal.
            let report = self.publish_outbox_once().await;
            if report.published > 0 || report.archived > 0 {
                tracing::info!(brain = %name, published = report.published, archived = report.archived, "drained bus outbox at open");
            }
            // D2 (item 36): the same fresh-open seam runs the lazy
            // docket expiry sweep — v1 has no background timer, so
            // opening (and every docket transition) is when expired
            // leases release.
            let released = self.expire_dockets_once().await;
            if !released.is_empty() {
                tracing::info!(brain = %name, released = released.len(), "expired docket leases at open");
            }
            // 2f7b turn-2 F4: the same fresh-open seam finishes
            // journaled bus settlements whose checkpoint
            // publish or retraction never landed before the
            // daemon went away. Under the exclusive settlement
            // guard (2f7b t3 F2): an ack already in flight on
            // this handle finishes its settle→publish span first.
            let settlement = self.settlement_guard().await;
            if let Err(e) = self.recover_pending_presented_for_brain(&settlement, &brain) {
                tracing::error!(brain = %name, error = %e, "settlement recovery refused at open; journal kept");
            }
        }
        Ok(brain)
    }

    /// Snapshot of the currently open brains (name + handle) — the
    /// sweeps that walk open state (D2 docket expiry) read the map
    /// through here instead of reaching into it.
    pub(crate) async fn open_brains(&self) -> Vec<(BrainName, Arc<OpenBrain>)> {
        self.open
            .read()
            .await
            .iter()
            .map(|(n, b)| (n.clone(), b.clone()))
            .collect()
    }

    /// Open (and heal) a brain WITHOUT draining: the publisher opens
    /// cold targets through here, so opening a target never starts a
    /// nested sweep over the row already being published (E3
    /// review). Returns the handle plus whether THIS call opened it.
    async fn open_brain(&self, name: &BrainName) -> Result<(Arc<OpenBrain>, bool), StoreError> {
        if let Some(b) = self.open.read().await.get(name) {
            return Ok((b.clone(), false));
        }
        // Opens are serialized under the map's WRITE lock (and so are
        // deletes): an opener can never race a delete into caching a
        // handle for a removed directory.
        let mut open = self.open.write().await;
        if let Some(b) = open.get(name) {
            return Ok((b.clone(), false));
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
        // The daemon knows the catalog identity exactly: stamp it as
        // the bus source name (E2) so cursor keys never depend on
        // path inference at open. E3 heal below derives tagged
        // outbox emits from this identity too — it must land BEFORE
        // heal, never fall back to the manifest name.
        partition.set_source_name(name.clone());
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
        // M4 embed-text format: stored vectors were composed under the
        // stamped format; a mismatch (incl. a pre-M4 brain, whose stamp
        // is absent and whose vectors are legacy v1) is refused loudly
        // here — never silently searched — until `braind reembed`
        // rebuilds it. A fresh, empty brain is stamped current.
        let want_format = brain_embed::current_embed_text_format();
        // An absent stamp means legacy v1 vectors (pre-M4); under a
        // legacy-mode process that IS the wanted format — stamp it.
        let stored_format = partition.embed_text_format()?;
        match stored_format {
            Some(v) if v == want_format => {}
            None if knowledge.record_count().await? == 0
                || want_format == brain_embed::EMBED_TEXT_FORMAT_LEGACY =>
            {
                partition.set_embed_text_format(want_format)?;
            }
            stored => {
                return Err(StoreError::InvalidManifest {
                    path: dir.display().to_string(),
                    detail: format!(
                        "embed-text format {} (this build writes {want_format}) — rebuild it with `braind reembed {name}` (daemon stopped); a mixed-format brain is never silently searched",
                        stored.map_or_else(
                            || format!("unset (legacy v{})", brain_embed::EMBED_TEXT_FORMAT_LEGACY),
                            |v| v.to_string()
                        )
                    ),
                });
            }
        }
        heal(&partition, &knowledge).await?;
        let brain = Arc::new(OpenBrain {
            name: name.clone(),
            canonical,
            partition,
            knowledge,
            projection_dirty: ProjectionDirty::default(),
            unembedded_dirty: ProjectionDirty::default(),
            write: Arc::new(Mutex::new(())),
        });
        // A log restored or truncated while it was closed: lower the
        // checkpoints ahead of its head before any caller holds the
        // handle, so nothing appends at the reused seqs first.
        self.repair_lost_tail_logged(&brain);
        // Hold this brain's writer lock before publishing the handle so
        // projection reconciliation runs outside the global open-map lock
        // while still serializing ahead of writers on this brain.
        let write_guard = brain.write_lock().await;
        open.insert(name.clone(), brain.clone());
        drop(open);

        // A long backlog of table versions takes minutes to compact, so it
        // holds this brain's writer lock only: other brains stay usable.
        #[cfg(test)]
        run_before_compaction_pause(name).await;
        brain_store::compact_if_fragmented(&brain.partition, &brain.knowledge).await;

        // Chunks a write could not embed are repaired the same way; like
        // the reconcile below, it never refuses the open.
        crate::tools::repair_unembedded(self, &brain).await;

        // The ledger's projections are a derived index (§6): reconcile them
        // against the rows by description hash so a crash or embed failure
        // mid-projection heals here. An embed outage must not refuse the
        // open — the brain stays readable and the next write retries.
        match self
            .projector
            .reconcile(&brain.partition, &brain.knowledge)
            .await
        {
            Ok(r) => {
                if r.changed > 0 {
                    tracing::info!(brain = %name, changed = r.changed, "reconciled row projections");
                }
                if r.failed > 0 {
                    tracing::warn!(brain = %name, failed = r.failed, "some row projections still deferred");
                    brain.projection_dirty.mark();
                }
            }
            Err(e) => {
                tracing::warn!(brain = %name, error = %e, "projection reconcile failed at open; deferred");
                brain.projection_dirty.mark();
            }
        }
        drop(write_guard);
        Ok((brain, true))
    }

    /// Drain every OPEN brain's bus outbox once (E3 publisher, item
    /// 26): each unpublished row is appended into its explicit
    /// `target_brain` space via `Bus::append` — whose
    /// `source_event_id` dedupe makes a re-drain after any crash
    /// window return the ONE original event — then stamped
    /// published in the source. An unopened target is opened via
    /// [`AppState::brain`]; a target that cannot open (deleted,
    /// nonexistent) leaves its row unpublished and COUNTED in the
    /// report, never dropped, and never blocks other rows, other
    /// brains, or the state writes that emitted them. No background
    /// task in v1: this runs after every mutating dispatch and
    /// whenever a brain opens, making at most
    /// [`OUTBOX_SWEEP_ATTEMPTS`] append attempts each time.
    /// Coordination (E2 stack): touches no cursor/ack state —
    /// appends and outbox stamps only.
    pub async fn publish_outbox_once(&self) -> OutboxDrainReport {
        const DRAIN_LIMIT: usize = 512;
        let mut report = OutboxDrainReport::default();
        // Iterative worklist (E3 review): targets opened on demand
        // join the queue as sources instead of triggering a nested
        // sweep, and each source is paged with a keyset continuation
        // so a full page of failed rows cannot starve the healthy
        // rows behind it. A target that is rate limited or will not
        // open refuses every row alike, so it costs one attempt per
        // sweep. A sweep that reaches its bound leaves a resume point,
        // so rows that keep failing cannot hold back the rest.
        let mut sources = self.open_brains().await;
        sources.sort_by(|a, b| a.0.cmp(&b.0));
        let mut resume = self
            .outbox_resume
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if let Some(r) = &resume {
            let at = sources.iter().position(|(n, _)| *n >= r.source);
            sources.rotate_left(at.unwrap_or(0));
        }
        let mut queue: VecDeque<(BrainName, Arc<OpenBrain>)> = sources.into();
        let mut visited: HashSet<BrainName> = HashSet::new();
        let mut blocked: HashSet<BrainName> = HashSet::new();
        let mut attempts = 0;
        'sources: while let Some((source_name, source)) = queue.pop_front() {
            if !visited.insert(source_name.clone()) {
                continue;
            }
            let mut after = resume
                .take_if(|r| r.source == source_name)
                .and_then(|r| r.after);
            loop {
                let rows = match source.partition.bus().drain_outbox_after(
                    DRAIN_LIMIT,
                    after.as_ref().map(|a| (a.0.as_str(), a.1.as_str())),
                ) {
                    Ok(rows) => rows,
                    Err(e) => {
                        report
                            .failures
                            .push(format!("{source_name}: drain outbox: {e}"));
                        break;
                    }
                };
                if rows.is_empty() {
                    break;
                }
                let full_page = rows.len() == DRAIN_LIMIT;
                for row in &rows {
                    let key = (row.created_at.clone(), row.source_event_id.clone());
                    let target = self.outbox_target(&row.target_brain);
                    if target.as_ref().is_ok_and(|t| blocked.contains(t)) {
                        report.skipped += 1;
                        after = Some(key);
                        continue;
                    }
                    if attempts == OUTBOX_SWEEP_ATTEMPTS {
                        *self.outbox_resume.lock().unwrap_or_else(|p| p.into_inner()) =
                            Some(OutboxResume {
                                source: source_name,
                                after,
                            });
                        report.deferred = true;
                        break 'sources;
                    }
                    attempts += 1;
                    after = Some(key);
                    let (outcome, opened) =
                        self.publish_outbox_row(&source_name, &source, row).await;
                    // A target the attempt OPENED joins the worklist
                    // even when this row's append or mark failed
                    // (9605 turn-2): its own recovery sweep is owed
                    // by the open, not by this row's success.
                    if let Some((target_name, target)) = opened {
                        if !visited.contains(&target_name) {
                            queue.push_back((target_name, target));
                        }
                    }
                    match outcome {
                        Ok(marked) => {
                            // Only a successful mark transition is a
                            // publication: a racing sweep that lost
                            // the CAS appended nothing new.
                            if marked {
                                report.published += 1;
                            }
                        }
                        Err(e) => {
                            report.failed += 1;
                            if matches!(
                                e,
                                OutboxError::RateLimited(_) | OutboxError::TargetUnavailable(_)
                            ) {
                                blocked.extend(target.ok());
                            }
                            if report.failures.len() < OUTBOX_FAILURE_SAMPLES {
                                report.failures.push(format!(
                                    "{source_name}: outbox {} -> {}: {e}",
                                    row.source_event_id, row.target_brain
                                ));
                            }
                        }
                    }
                }
                if !full_page {
                    break;
                }
            }
        }
        // The loud backlog: counted fresh across everything open NOW
        // (targets opened on demand included), oldest first.
        let open_now: Vec<(BrainName, Arc<OpenBrain>)> = self
            .open
            .read()
            .await
            .iter()
            .map(|(n, b)| (n.clone(), b.clone()))
            .collect();
        let mut consumers = None;
        for (name, brain) in &open_now {
            match brain.partition.bus().outbox_backlog() {
                Ok((count, oldest)) => {
                    report.unpublished += count;
                    if let Some(oldest) = oldest {
                        if report
                            .oldest_unpublished_at
                            .as_deref()
                            .is_none_or(|cur| oldest.as_str() < cur)
                        {
                            report.oldest_unpublished_at = Some(oldest);
                        }
                    }
                }
                Err(e) => report.failures.push(format!("{name}: outbox backlog: {e}")),
            }
            // E4 archive sweep on the same cadence as the drain (every
            // mutating dispatch, and the fresh-open seam in `brain()` —
            // `AppState::open` itself opens no brains, so this is where
            // "sweep at open" can actually run): events past the live
            // window move to the archive with their identity intact,
            // except those a durable checkpoint still holds (A7).
            // A sweep failure is reported, never fatal to other brains.
            match self.sweep_retention(name, brain, &mut consumers) {
                Ok(moved) => {
                    if moved > 0 {
                        tracing::info!(brain = %name, moved, "archived bus events past the live window");
                    }
                    report.archived += moved;
                }
                Err(e) => report.failures.push(format!("{name}: archive sweep: {e}")),
            }
        }
        report.oldest_unpublished_age_secs = report
            .oldest_unpublished_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|t| (Utc::now() - t.with_timezone(&Utc)).num_seconds().max(0));
        if report.unpublished > 0 {
            tracing::warn!(
                unpublished = report.unpublished,
                oldest = ?report.oldest_unpublished_at,
                failed = report.failed,
                skipped = report.skipped,
                deferred = report.deferred,
                "bus outbox backlog remains unpublished"
            );
        }
        report
    }

    /// Outbox targets are canonical names; the open map is keyed by
    /// LOCAL names. Localize against the daemon origin (the same
    /// resolution every verb applies) before BOTH the lookup and the
    /// same-partition check — a foreign-origin spelling localizes to
    /// itself and keeps addressing its literal path.
    fn outbox_target(&self, raw: &str) -> Result<BrainName, String> {
        BrainName::parse(raw)
            .map(|n| n.localize(&self.origin))
            .map_err(|e| e.to_string())
    }

    /// Publish one outbox row: append into the target space, then
    /// stamp the source row. The append carries the row's
    /// `source_event_id` as BOTH its event identity and its dedupe
    /// key, and the row's `created_at` as the event time — a
    /// re-drain after a crash between append and stamp re-appends
    /// the identical event and gets the original back. Returns the
    /// delivery outcome plus the opened target (whenever opening
    /// succeeded, whatever the outcome) so the caller can sweep
    /// the target's own outbox in the same pass.
    async fn publish_outbox_row(
        &self,
        source_name: &BrainName,
        source: &OpenBrain,
        row: &brain_store::OutboxRow,
    ) -> (
        Result<bool, OutboxError>,
        Option<(BrainName, Arc<OpenBrain>)>,
    ) {
        let payload: serde_json::Value = match serde_json::from_str(&row.payload_json) {
            Ok(p) => p,
            Err(e) => return (Err(OutboxError::Row(format!("payload: {e}"))), None),
        };
        let Some(body) = payload["body"].as_str() else {
            let e = OutboxError::Row("payload carries no body".to_string());
            return (Err(e), None);
        };
        let target_name = match self.outbox_target(&row.target_brain) {
            Ok(n) => n,
            Err(e) => return (Err(OutboxError::Row(e)), None),
        };
        let (target, _) = match self.open_brain(&target_name).await {
            Ok(t) => t,
            Err(e) => return (Err(OutboxError::TargetUnavailable(e)), None),
        };
        let opened = Some((target_name.clone(), target.clone()));
        let delivered = (|| -> Result<bool, OutboxError> {
            let strings = |v: &serde_json::Value| -> Vec<String> {
                v.as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let text = |v: &serde_json::Value| v.as_str().map(str::to_string);
            // The stored target event carries the payload's `data` (the
            // source item/record reference, the request-time actor, the
            // title) as the agreed body footer — the cross-brain
            // replacement for the partition-local item_id below.
            // Fitted to the cap the append below enforces.
            let cap = self.config.bus.caps().max_body_bytes;
            let body = brain_store::encode_outbox_body_within(body, &payload["data"], cap);
            let mut event =
                brain_store::NewEvent::new(row.source_event_id.clone(), row.class, body);
            event.source_event_id = Some(row.source_event_id.clone());
            event.tags = strings(&payload["tags"]);
            // Writer provenance on the event envelope too: the payload's
            // own agent_id wins; otherwise the registered agent inside
            // the request-time actor stamp.
            event.agent_id = text(&payload["agent_id"]).or_else(|| {
                let actor: serde_json::Value =
                    serde_json::from_str(payload["data"]["actor"].as_str()?).ok()?;
                actor["agent"]["agent_id"].as_str().map(str::to_string)
            });
            event.recipient_agent_id = text(&payload["recipient_agent_id"]);
            event.reply_to = text(&payload["reply_to"]);
            event.created_at = Some(row.created_at.clone());
            // `item_id` is a foreign key into the TARGET partition's own
            // ledger: it names the same row only when target == source.
            if target_name == *source_name {
                event.item_id = payload["item_id"].as_i64();
            }
            // E4 capacity mapping: the append runs under the [bus] caps
            // with the DELIVERY time as its admission clock (9605
            // turn-2) — the event keeps the row's source timestamp
            // (`event.created_at` above) and its source identity, but
            // a re-drain is charged to the CURRENT rate window, so a
            // capacity refusal inside some long-expired burst window
            // can never become permanent. A capacity refusal
            // (BusRateLimited) ends this target's attempts for the
            // sweep: the caller counts it in the drain report and this
            // row stays unpublished, so the plan/learn that emitted it
            // remains a successful state write. State writes win; only
            // new bus traffic is ever refused.
            let stored = target
                .partition
                .bus()
                .append_with_caps_now(&event, &self.config.bus.caps())
                .map_err(|e| match e {
                    StoreError::BusRateLimited { .. } => OutboxError::RateLimited(e),
                    other => OutboxError::Row(other.to_string()),
                })?;
            let marked = source
                .partition
                .bus()
                .mark_published(&row.source_event_id, &stored.event_id)
                .map_err(|e| OutboxError::Row(e.to_string()))?;
            Ok(marked)
        })();
        (delivered, opened)
    }

    /// Create-and-open (attach {create: true}), stamping this host's
    /// origin. Nested names create their namespace directories; a parent
    /// that is itself a partition is untouched (interior nodes, §2).
    pub async fn create_brain(
        &self,
        name: &BrainName,
        description: &str,
    ) -> Result<Arc<OpenBrain>, StoreError> {
        self.create_brain_with_kind(name, description, &PartitionKind::Plain)
            .await
    }

    /// Create-and-open with a space/bundle kind (D1): the kind is
    /// stamped into the new partition's manifest at creation and is
    /// immutable afterward. The attach wire args that will carry a
    /// caller-chosen kind are D3 — every existing call site creates
    /// Plain through [`AppState::create_brain`].
    pub async fn create_brain_with_kind(
        &self,
        name: &BrainName,
        description: &str,
        kind: &PartitionKind,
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
        Partition::create_with_kind(&dir, &manifest, kind)?;
        self.catalog.rescan(&self.home.brains_dir())?;
        self.brain(name).await
    }

    /// Retire a partition (§8 `delete`): drop the shared handles, remove
    /// ITS OWN stores, update the catalog. An interior node's children
    /// survive — only `state.sqlite` and `knowledge.lance/` go; the
    /// directory itself is removed only once it is empty.
    /// The on-disk space/bundle kind of `name` (D3 gate input),
    /// read through a plain partition open like the catalog scan.
    /// No manifest evidence at all (a foreign file at the
    /// partition path, or a file neither read can read) leaves
    /// the kind indeterminate, and an indeterminate kind
    /// REFUSES the delete (64a6 turn-2 F1): only a positively
    /// classified partition may be unlinked.
    ///
    /// A failed partition OPEN never degrades to `None` when
    /// the kind keys are still readable (64a6 F1): the open can
    /// fail on a recoverable write (the v9→v10 manifest stamp
    /// faults and the upgrade rolls back) while the bundle kind
    /// and its unpublished outbox rows survive intact, and the
    /// old open-error→`None` fold deleted straight past the
    /// closeout gate. The classification therefore preserves
    /// the open error and falls back to a READ-ONLY manifest
    /// lookup (`brain_store::bus::read_only_partition_kind`):
    /// a proven-plain partition still deletes as before, a
    /// proven bundle/space refuses in `delete_brain`, and
    /// present-but-broken kind keys refuse as unestablishable.
    /// The classification also binds the partition's file
    /// identity (`bus_source_id`, 64a6 F2) so the unlink can
    /// verify it still acts on the partition it classified.
    fn classify_partition_on_disk(&self, name: &BrainName) -> DiskPartition {
        let dir = self.home.brain_dir(name);
        match Partition::open_in(&self.home.brains_dir(), &dir) {
            Ok(p) => {
                // Identity-read errors are PRESERVED, never
                // discarded into an unbound classification
                // (64a6 turn-2 F2): a BLOB `bus_source_id`
                // leaves the kind readable but the identity
                // undecodable, and that classification must
                // refuse rather than match any replacement.
                let (identity, identity_error) = match p.bus_source_id() {
                    Ok(id) => (Some(id), None),
                    Err(e) => (None, Some(e.to_string())),
                };
                match p.partition_kind() {
                    Ok(kind) => DiskPartition {
                        kind: Some(kind),
                        identity,
                        identity_error,
                        open_error: None,
                        broken_kind: None,
                    },
                    Err(e) => DiskPartition {
                        kind: None,
                        identity,
                        identity_error,
                        open_error: None,
                        broken_kind: Some(e.to_string()),
                    },
                }
            }
            Err(e) => {
                let open_error = Some(e.to_string());
                match brain_store::bus::read_only_partition_kind(&dir.join(STATE_DB)) {
                    Some((Ok(kind), identity)) => DiskPartition {
                        kind: Some(kind),
                        identity,
                        identity_error: None,
                        open_error,
                        broken_kind: None,
                    },
                    Some((Err(broken), identity)) => DiskPartition {
                        kind: None,
                        identity,
                        identity_error: None,
                        open_error,
                        broken_kind: Some(broken),
                    },
                    // Both reads failed: kind and identity stay
                    // unbound and `refusal()` refuses the
                    // delete as indeterminate (64a6 turn-2 F1).
                    None => DiskPartition {
                        kind: None,
                        identity: None,
                        identity_error: None,
                        open_error,
                        broken_kind: None,
                    },
                }
            }
        }
    }

    /// Every bundle whose manifest `bundle_space` names `space`
    /// (D3 space gate): a catalog rescan first (a copied-in bundle
    /// counts), then each catalog row's manifest kind. Name
    /// spellings compare local, localized, and canonical — the
    /// stored `bundle_space`, this host's local name, and the
    /// space's canonical name are one partition (§2).
    ///
    /// A candidate whose relationship cannot be established REFUSES
    /// the delete (item 64 F3) — an unestablished candidate is never
    /// "no dependency", or the delete would orphan a bundle that
    /// still names this space and needs it to close out. Candidates
    /// are every catalog row PLUS every directory the rescan skipped
    /// (a copied-in partition that failed to open has no fresh row).
    /// The manifest is read independently of a writable open: a
    /// failed open (e.g. a faulted migration) falls back to the
    /// read-only kind lookup the delete gate itself uses, and only a
    /// partition neither read can classify refuses as indeterminate.
    fn bundles_naming_space(&self, space: &BrainName) -> Result<Vec<String>, StoreError> {
        let report = self.catalog.rescan(&self.home.brains_dir())?;
        let canonical = self
            .catalog
            .get(space)?
            .and_then(|e| space.canonical(&e.origin).ok());
        let mut candidates: Vec<(String, std::path::PathBuf)> = self
            .catalog
            .list()?
            .into_iter()
            .filter(|e| e.name != *space)
            .map(|e| (e.name.to_string(), e.path))
            .collect();
        for skipped in &report.skipped {
            let dir = self.home.brains_dir().join(skipped);
            if skipped != space.as_str()
                && dir.join(STATE_DB).is_file()
                && !candidates.iter().any(|(n, _)| n == skipped)
            {
                candidates.push((skipped.clone(), dir));
            }
        }
        let mut out = Vec::new();
        for (name, dir) in candidates {
            let indeterminate = |why: String| StoreError::CloseoutRefused {
                brain: space.to_string(),
                detail: format!(
                    "cannot establish whether {name} names this space as its bundle_space ({why}); \
                     nothing was removed"
                ),
            };
            let named = match Partition::open_in(&self.home.brains_dir(), &dir) {
                Ok(p) => match p.partition_kind() {
                    Ok(PartitionKind::Bundle { space: named }) => Some(named),
                    Ok(_) => None,
                    Err(e) => return Err(indeterminate(format!("kind unreadable: {e}"))),
                },
                Err(open_error) => {
                    match brain_store::bus::read_only_partition_kind(&dir.join(STATE_DB)) {
                        Some((Ok(PartitionKind::Bundle { space: named }), _)) => Some(named),
                        Some((Ok(_), _)) => None,
                        Some((Err(broken), _)) => {
                            return Err(indeterminate(format!(
                                "open failed: {open_error}; kind keys broken: {broken}"
                            )))
                        }
                        None => {
                            return Err(indeterminate(format!(
                                "open failed: {open_error}; manifest unreadable"
                            )))
                        }
                    }
                }
            };
            if let Some(named) = named {
                if named == *space
                    || named.localize(&self.origin) == *space
                    || canonical.as_ref() == Some(&named)
                {
                    out.push(name);
                }
            }
        }
        Ok(out)
    }

    pub async fn delete_brain(&self, name: &BrainName) -> Result<(), StoreError> {
        let dir = self.home.brain_dir(name);
        if !dir.join(STATE_DB).is_file() {
            return Err(StoreError::BrainNotFound(name.to_string()));
        }
        // D3 closeout gate, preparation half (BEFORE the open map's
        // write lock, because opening handles takes it): a proven
        // bundle opens itself AND its space through `open_brain`
        // (never `brain()` — a fresh open there drains the very
        // outbox the probe must count) and takes the bundle's
        // writer lock, held across probe + space append + removal
        // so no daemon writer can add bundle-local work between
        // the probe and the unlink. A bundle that will not open,
        // or whose space will not, refuses here with every session
        // untouched — the append target must be proven before the
        // gate can promise the closeout record lands.
        let classified = self.classify_partition_on_disk(name);
        #[cfg(test)]
        run_after_classify_pause(name).await;
        // A failed open never bypasses the gate (64a6 F1): a
        // proven bundle/space that cannot be opened, or kind
        // keys too broken to establish a kind, refuses here
        // with every store intact.
        if let Some(err) = classified.refusal(name) {
            return Err(err);
        }
        let kind = classified.kind.clone();
        let mut bundle_handles: Option<(Arc<OpenBrain>, Arc<OpenBrain>)> = None;
        let mut unresolved: Vec<String> = Vec::new();
        let mut _bundle_write: Option<OwnedMutexGuard<()>> = None;
        if let Some(PartitionKind::Bundle { space }) = &kind {
            let space_local = space.localize(&self.origin);
            if space_local == *name {
                return Err(StoreError::CloseoutRefused {
                    brain: name.to_string(),
                    detail: "bundle names itself as its own space".into(),
                });
            }
            let (bundle, _) = self.open_brain(name).await?;
            let (space_brain, _) = self.open_brain(&space_local).await?;
            _bundle_write = Some(bundle.write_lock().await);
            // Reconcile BEFORE the probe (9605 turn-7 F1): a
            // cached bundle never re-runs open's heal, and a
            // publish that crashed after its Lance records
            // append but before `finish_publish` stamped its
            // intent is invisible to the SQLite probe (no
            // stamp, no shadow row) while still owing a bus
            // completion. Under this writer lock no daemon
            // publish can be in flight — every learn path
            // takes the same lock — so reconciliation here is
            // total: each surviving intent either completes
            // its publication (stamp + owed emit land, and
            // the probe below counts it) or is proven a
            // never-published orphan and cleared. A reconcile
            // error refuses the delete whole, bundle intact:
            // closeout never discards a completion whose
            // qualification stamp could still land.
            brain_store::reconcile_pending_writes(&bundle.partition, &bundle.knowledge).await?;
            // Verify reconciliation's OUTCOME, still under the
            // writer lock (9605 turn-8 F1): a successful
            // reconcile is not itself proof the stamp landed —
            // `finish_publish` preserves ordinary publish
            // success on emit errors by keeping the intent, so
            // when the qualification write itself keeps failing
            // the reconcile above succeeds with the unstamped
            // intent kept, and once superseded the SQLite
            // probe below cannot prove the version qualified
            // and would count nothing. An authoritatively
            // published, tagged version whose intent still
            // stands has no durably established qualification:
            // refuse whole, bundle and sessions intact, until
            // the write lands and a later heal delivers it. A
            // completion is deleted only once its qualification
            // is durably established — a persistent write
            // failure keeps it, loud and recoverable. The
            // refusal itself is decided with the probes below,
            // after them: a completion the SQLite probe already
            // proves keeps the probe-count refusal its callers
            // name, and this outcome check refuses exactly the
            // remainder the probe cannot prove.
            unresolved =
                brain_store::unresolved_published_intents(&bundle.partition, &bundle.knowledge)
                    .await?;
            bundle_handles = Some((bundle, space_brain));
        }
        // Hold the map's write lock across removal + fs delete: a
        // concurrent open serializes behind us and fails cleanly on the
        // missing store instead of caching a deleted partition.
        // In-flight operations on already-shared Arc handles fail benignly
        // (POSIX keeps their open fds valid until dropped).
        let mut open = self.open.write().await;
        // Bind the decision to the partition it was made for
        // (64a6 F2): classification happened BEFORE this write
        // guard, so the partition at this path may since have
        // been retired and REPLACED under the same name (an
        // overlapping delete + recreate). Re-classify under the
        // guard, before any decision or mutation: a changed
        // kind or file identity means this delete is stale and
        // refuses, leaving the replacement — and any completion
        // it owes — intact for its own delete to gate.
        if !dir.join(STATE_DB).is_file() {
            return Err(StoreError::BrainNotFound(name.to_string()));
        }
        let reclassified = self.classify_partition_on_disk(name);
        if let Some(err) = reclassified.refusal(name) {
            return Err(err);
        }
        if !classified.same_partition(&reclassified) {
            return Err(StoreError::CloseoutRefused {
                brain: name.to_string(),
                detail: "stale delete: the partition identity or kind changed \
                         since classification"
                    .into(),
            });
        }
        // D3 closeout gate, decision half — INSIDE the delete
        // protocol and BEFORE any registry retained-row clearing,
        // so a refusal leaves sessions byte-identical and the
        // bundle intact. Proven-plain partitions skip both
        // arms and delete exactly as before (a kind that could
        // not be established refused above and never reaches
        // this point).
        match &kind {
            Some(PartitionKind::Bundle { .. }) => {
                let (bundle, space_brain) = bundle_handles
                    .as_ref()
                    .expect("bundle handles prepared above");
                let ledger_probe = bundle.partition.ledger().closeout_probe()?;
                let bus_probe = bundle.partition.bus().closeout_probe()?;
                if ledger_probe.blocks() || bus_probe.blocks() {
                    return Err(StoreError::CloseoutRefused {
                        brain: name.to_string(),
                        detail: format!(
                            "unresolved bundle-local work: {} {}",
                            ledger_probe.summary(),
                            bus_probe.summary()
                        ),
                    });
                }
                // The reconciliation outcome the probes cannot
                // see (9605 turn-8 F1): the probes just cleared,
                // yet a published, tagged version's intent still
                // stands because its qualification write kept
                // failing — deleting now would discard its
                // completion with the stores.
                if !unresolved.is_empty() {
                    return Err(StoreError::CloseoutRefused {
                        brain: name.to_string(),
                        detail: format!(
                            "published versions still owe a bus completion whose qualification is not durably established: {}",
                            unresolved.join(", ")
                        ),
                    });
                }
                // The closeout record lands on the SPACE before
                // anything is removed: one completion naming the
                // bundle (canonical) + the probe counts, under the
                // deterministic id derived from (bundle canonical
                // name + bundle source incarnation), so a crash-then-retry
                // re-append returns the original and can never
                // double-record. If this append fails, the delete
                // refuses whole — sessions and bundle untouched.
                let incarnation = bundle.partition.bus().source_incarnation()?;
                let event = brain_store::NewEvent::new(
                    brain_store::bus::closeout_event_id(&bundle.canonical, &incarnation),
                    brain_store::EventClass::Completion,
                    format!(
                        "bundle {} closed out: {} {}",
                        bundle.canonical,
                        ledger_probe.summary(),
                        bus_probe.summary()
                    ),
                );
                space_brain
                    .partition
                    .bus()
                    .append_with_caps_now(&event, &self.config.bus.caps())?;
            }
            Some(PartitionKind::Space) => {
                let bundles = self.bundles_naming_space(name)?;
                if !bundles.is_empty() {
                    return Err(StoreError::SpaceInUse {
                        space: name.to_string(),
                        bundles,
                    });
                }
            }
            _ => {}
        }
        // The cached handle STAYS in the map while the partition
        // survives: dropping it up front let a later open allocate a
        // SECOND writer mutex for the surviving partition while an
        // in-flight caller still held the first handle. It is evicted
        // the moment the authoritative `state.sqlite` is removed
        // (below, under this same guard) — from then on the partition
        // is gone even if a later fallible step fails, and no lookup
        // may resolve it through the cache.
        // The retiring source's canonical key, from authoritative
        // identity only: the open handle's stamped identity, else
        // its catalog row's origin, else the partition's OWN
        // manifest on disk (the same origin `open_brain`
        // canonicalizes with — a cold nested local brain like
        // `plan/run/research` resolves to
        // `<user>/<host>/plan/run/research`, never to its bare
        // local path). A name is never classified canonical by
        // slash count (recorded naming decision; b149 turn-4 F4).
        // Only the VOLATILE delivery evidence is invalidated under
        // this key, and only once the unlink below has actually
        // landed. Durable checkpoints are NOT rewritten here:
        // brain-store binds each cursor position to its source
        // incarnation, so a brain later recreated under this name
        // restarts its subscribers at seq 0 at delivery/ack time,
        // while the original file — including one that survives a
        // FAILED unlink — keeps every session's recovery position
        // (675e turn-3; b149 turn-4 F3).
        let canonical = open
            .get(name)
            .map(|b| b.canonical.clone())
            .or_else(|| {
                self.catalog
                    .get(name)
                    .ok()
                    .flatten()
                    .and_then(|e| name.canonical(&e.origin).ok())
            })
            .or_else(|| {
                Partition::open_in(&self.home.brains_dir(), &dir)
                    .ok()
                    .and_then(|p| p.manifest().ok())
                    .and_then(|m| name.canonical(&m.origin).ok())
            });
        // Detach it from every session so a stale default scope can't
        // resurrect the name. Prefix subscriptions stay: they cover
        // whatever exists, and this no longer does. ALL durable
        // clears — live and retained — commit in ONE registry
        // transaction BEFORE any in-memory publish and BEFORE any
        // file is removed: a persist failure anywhere aborts the
        // delete with every scope intact, so the caller can simply
        // retry (R2).
        {
            let mut sessions = self.sessions.lock().unwrap();
            let mut batch: Vec<brain_store::SessionState> = Vec::new();
            let mut live_updates: Vec<(String, Session)> = Vec::new();
            let ids: Vec<String> = sessions.keys().cloned().collect();
            for id in &ids {
                let mut proposed = sessions[id].clone();
                let before = (proposed.attachments.len(), proposed.write_target.clone());
                proposed
                    .attachments
                    .retain(|a| !matches!(&a.spec, NameSpec::Exact(n) if n == name));
                if proposed.write_target.as_ref() == Some(name) {
                    proposed.write_target = None;
                }
                if (proposed.attachments.len(), proposed.write_target.clone()) != before {
                    // Not session activity: keep the stored activity
                    // time and skip the agent heartbeat.
                    let updated_at = proposed.last_heartbeat_at.unwrap_or_else(Utc::now);
                    batch.push(stored_state(id, &proposed, updated_at));
                    live_updates.push((id.clone(), proposed));
                }
            }
            // Retained rows too: a session past the TTL is absent from
            // memory but its registry row still names this brain, and
            // a later TTL raise would rehydrate the deleted target.
            // Live ids are handled above; this sweep is idempotent,
            // so a failed delete retries cleanly. Cursor,
            // subscriptions, prefixes, and the activity timestamp are
            // preserved verbatim — the cursor's per-incarnation
            // binding, not this sweep, retires a deleted source's
            // position when (and only when) a new log actually
            // appears under the name.
            for restored in self.registry.restore_all()? {
                if sessions.contains_key(&restored.session_id) {
                    continue;
                }
                let Some(mut st) = restored.state else {
                    continue;
                };
                let before = (st.attachments.len(), st.write_target.clone());
                st.attachments
                    .retain(|a| !matches!(&a.spec, NameSpec::Exact(n) if n == name));
                if st.write_target.as_ref() == Some(name) {
                    st.write_target = None;
                }
                if (st.attachments.len(), st.write_target.clone()) != before {
                    batch.push(st);
                }
            }
            self.registry.upsert_states(&batch)?;
            for (id, proposed) in live_updates {
                sessions.insert(id, proposed);
            }
        }
        // The authoritative file goes FIRST, and the cached handle is
        // evicted under this same write guard immediately after —
        // before any later fallible step (sidecars, Lance, catalog)
        // can return with the removed partition still addressable.
        match std::fs::remove_file(dir.join(STATE_DB)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        open.remove(name);
        // The volatile invalidation lands only now that the unlink
        // has: a delete that failed above returns with the source
        // still present and every session's delivery evidence —
        // like its durable checkpoint — exactly as it was, so no
        // session has to re-earn a position in a surviving log.
        // When no authority resolved the retiring identity
        // (`canonical` is `None`: no handle, no catalog row,
        // manifest unreadable), the partition at this path is
        // either local — canonical under this host's origin — or
        // imported living at its canonical path (the name itself);
        // forget both candidate keys. Only volatile evidence is at
        // stake, and losing a namesake's costs a redelivery, never
        // a skip (durable presented rows re-seed it).
        let forget_keys: Vec<BrainName> = match &canonical {
            Some(k) => vec![k.clone()],
            None => {
                let mut ks = vec![name.clone()];
                if let Ok(c) = name.canonical(&self.origin) {
                    if c != *name {
                        ks.push(c);
                    }
                }
                ks
            }
        };
        for k in &forget_keys {
            self.bus_sessions.forget_source(k);
        }
        for f in [format!("{STATE_DB}-wal"), format!("{STATE_DB}-shm")] {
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

    /// The volatile bus delivery-evidence registry (E5 accessor;
    /// the semantics live in `crate::bus`).
    pub fn bus_sessions(&self) -> &crate::bus::BusSessionRegistry {
        &self.bus_sessions
    }

    /// Names of the brains currently open (E5 accessor: event-id
    /// resolution also searches already-open partitions).
    pub async fn open_brain_names(&self) -> Vec<BrainName> {
        self.open.read().await.keys().cloned().collect()
    }

    // ── sessions (transport-keyed default scope, §8) ────────────────────

    pub fn session(&self, id: &str) -> Session {
        self.session_at(id, Utc::now())
    }

    /// Read-only session snapshot: the same expiry-aware clone
    /// `session()` returns, but WITHOUT the read-touch write-through
    /// (no activity bump, no heartbeat presence event). For reads
    /// that piggyback on a call whose dispatch already recorded the
    /// touch — the envelope digest (item 37) must never append
    /// presence rows for presenting an inbox.
    pub fn session_snapshot(&self, id: &str) -> Session {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, Utc::now());
        sessions.get(id).cloned().unwrap_or_default()
    }

    /// Whether `id` names a live session: neither ended nor expired.
    #[cfg(feature = "grpc")]
    pub(crate) fn session_is_live(&self, id: &str) -> bool {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, Utc::now());
        sessions.contains_key(id)
    }

    /// The session state a checkpoint publish will seed from
    /// (b149 turn-8 F1): the live cached clone when there is
    /// one, otherwise EXACTLY the rebuild seed
    /// `update_session_inner` proposes from on a cache miss —
    /// an expired-but-retained row contributes its retained
    /// cursor, subscriptions, and agent labels (attach scope
    /// cleared), a never-seen id starts default, and an ENDED
    /// agent refuses with [`StoreError::SessionEnded`], cache
    /// evicted, just as publication would. Ack validation and
    /// the pre-write checkpoint comparison read through HERE,
    /// so expiry or an agent end can never make the comparison
    /// pass against a default session while publication loads
    /// (or refuses) the retained checkpoint behind it.
    /// Read-only: nothing is inserted or persisted.
    pub fn checkpoint_session(&self, id: &str) -> Result<Session, StoreError> {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, Utc::now());
        if let Some(existing) = sessions.get(id).cloned() {
            // A session cached before its agent was ended must
            // refuse here, not at the publish persist after
            // receipts were written (the restore_status rule).
            if let Some(restored) = self.registry.restore(id)? {
                if restored
                    .agent
                    .as_ref()
                    .is_some_and(|a| a.ended_at.is_some())
                {
                    sessions.remove(id);
                    return Err(StoreError::SessionEnded(id.to_string()));
                }
            }
            return Ok(existing);
        }
        self.seed_for_rebuild(id)
    }

    /// Refresh one live session's activity at `now` without returning
    /// its scope — the dispatch-entry heartbeat (R3): every verb
    /// traverses `tools::dispatch`, including query/state/pointer-
    /// follow, which never call `session()`. Unknown ids stay
    /// never-seen (no row is fabricated), exactly as `session()`.
    pub fn touch_session_at(&self, id: &str, now: DateTime<Utc>) {
        let _ = self.session_at(id, now);
    }

    /// `session()` at an injected clock (the daemon owns time; tests
    /// step it past the TTL).
    pub fn session_at(&self, id: &str, now: DateTime<Utc>) -> Session {
        let mut sessions = self.sessions.lock().unwrap();
        // Sampled by the caller, applied under the lock: touches
        // serialize in lock order, and activity never moves
        // backwards (see `next_activity`).
        self.expire_locked(&mut sessions, now);
        // An unknown id returns a default WITHOUT inserting or
        // persisting one — a never-seen session stays never-seen in
        // the registry, never a fabricated row.
        let Some(prior) = sessions.get(id).cloned() else {
            return Session::default();
        };
        // A read-touch is not a scope acknowledgement, so this path
        // stays infallible — but the durable commit still precedes
        // the in-memory publish: a failed touch leaves the prior
        // activity in both places instead of inventing a newer one.
        let activity = next_activity(prior.last_heartbeat_at, now);
        let mut proposed = prior.clone();
        proposed.last_seen = Some(Instant::now());
        proposed.last_heartbeat_at = Some(activity);
        match self.persist(id, &proposed, activity, true) {
            Ok(()) => {
                sessions.insert(id.to_string(), proposed.clone());
                proposed
            }
            // The agent was ended after this session was cached: the
            // scope is dead, not merely stale — evict it so the id
            // reports Expired (not Live) until re-registration.
            Err(StoreError::SessionEnded(_)) => {
                sessions.remove(id);
                Session::default()
            }
            // Fenced holder: keep the role witness intact (every
            // later commit keeps refusing) and surface it loudly.
            Err(e @ StoreError::RoleFenced { .. }) => {
                tracing::error!(session = %id, error = %e, "role fenced on heartbeat renewal; late heartbeat refused");
                prior
            }
            Err(e) => {
                tracing::error!(session = %id, error = %e, "session touch write-through failed");
                prior
            }
        }
    }

    /// The seed for a session id with no live in-memory entry. A map
    /// miss is three different states and each decides differently
    /// BEFORE a full-row upsert can run: never-seen starts default;
    /// expired-but-retained rebuilds with its old attach scope
    /// cleared but its recovery state (cursor, subscriptions, agent
    /// labels) merged back in — a plain default would persist
    /// `cursor_blob: None` over the retained checkpoint; an ENDED id
    /// refuses, staying expired until explicit re-registration
    /// clears `ended_at` (R1's resume path — the labelled path in
    /// `update_session_inner`, which seeds inside the registration
    /// transaction instead of calling this). Callers hold the
    /// sessions lock.
    fn seed_for_rebuild(&self, id: &str) -> Result<Session, StoreError> {
        let Some(restored) = self.registry.restore(id)? else {
            return Ok(Session::default());
        };
        if restored
            .agent
            .as_ref()
            .is_some_and(|a| a.ended_at.is_some())
        {
            return Err(StoreError::SessionEnded(id.to_string()));
        }
        let mut seed = rebuild_seed(&restored);
        // Post-eviction fencing must not bypass: rebind the live
        // role (if any) so ack/subscribe checks see it again.
        if let Some(agent) = &restored.agent {
            if let Some(b) = self
                .registry
                .role_for_agent_live(&agent.agent_id, Utc::now())?
            {
                seed.role = Some(b.role.clone());
                seed.role_generation = Some(b.claim_generation);
                if let Some(rs) = self.registry.role_state(&b.role)? {
                    seed.subscriptions = rs.subscriptions.clone();
                    seed.cursor_blob = rs.cursor_blob.clone();
                }
            }
        }
        Ok(seed)
    }

    /// Mutate one session's scope durably: the proposed scope commits
    /// to the registry BEFORE it is published in memory or returned
    /// (acknowledged) — a persist failure refuses with both the
    /// durable row and the in-memory map still on the old scope, so
    /// a restart can never resurrect a target the client was told
    /// had moved.
    pub fn update_session(
        &self,
        id: &str,
        f: impl FnOnce(&mut Session),
    ) -> Result<Session, StoreError> {
        self.update_session_inner(id, None, |s| {
            f(s);
            Ok(())
        })
    }

    /// Persist an acked delivery cursor (E2) as a compare-and-swap
    /// on the checkpoint it was computed from: `expected` is the
    /// exact stored blob the advance started from (`None` = the
    /// session never acked). The new blob is validated by
    /// brain-store's decoder — cursor semantics live ONLY there; the
    /// daemon compares opaque bytes under the session lock — and
    /// stored VERBATIM via the existing write-through, so the cursor
    /// commits before the ack is honored and a restart can never
    /// resurrect an older position. A stale writer (an advance
    /// computed from a superseded checkpoint, incl. an
    /// expired-but-retained one it never saw) refuses whole with
    /// [`StoreError::StaleCursor`]: the caller re-reads the current
    /// blob, recomputes through brain-store and retries — two
    /// disjoint advances can never erase each other's source. A
    /// corrupt or foreign-version blob refuses BEFORE any session
    /// state is touched (loud rebuild, never a silent reset).
    /// Attachments, write target and subscriptions ride the full-row
    /// clone unchanged.
    pub fn ack_cursor(
        &self,
        id: &str,
        expected: Option<&[u8]>,
        blob: Vec<u8>,
    ) -> Result<Session, StoreError> {
        brain_store::Cursor::decode(&blob)?;
        let sess = self.update_session_inner(id, None, |s| {
            // N2 settlement fencing (A4): a fenced role holder's ack refuses.
            if let (Some(role), Some(gen), Some(agent)) = (&s.role, s.role_generation, &s.agent_id)
            {
                self.registry
                    .check_role_generation(role, agent, gen, Utc::now())?;
            }
            if s.cursor_blob.as_deref() != expected {
                return Err(StoreError::StaleCursor(id.to_string()));
            }
            s.cursor_blob = Some(blob);
            Ok(())
        })?;
        // role_state already landed in the same transaction as
        // session_state inside persist (commit_session_fenced).
        Ok(sess)
    }

    /// Repair one session's checkpoint in place (registry and cache),
    /// compare-and-swap on `expected`, without recording activity.
    pub(crate) fn rewrite_checkpoint(
        &self,
        id: &str,
        expected: &[u8],
        blob: &[u8],
    ) -> Result<bool, StoreError> {
        let mut sessions = self.sessions.lock().unwrap();
        let rewritten = self.registry.rewrite_session_cursor(id, expected, blob)?;
        if let Some(cached) = sessions.get_mut(id) {
            if cached.cursor_blob.as_deref() == Some(expected) {
                cached.cursor_blob = Some(blob.to_vec());
            }
        }
        Ok(rewritten)
    }

    /// Persist a brain-store [`brain_store::ValidatedAck`]'s cursor:
    /// the token's bound session/agent must BE this checkpoint's
    /// target (B's sent evidence can never advance A's checkpoint,
    /// even when both started from equal blobs), `expected` must be
    /// the stored blob the token may replace
    /// ([`brain_store::ValidatedAck::checkpoint_base`] — the
    /// pre-reconciliation checkpoint when the token was validated
    /// against an incarnation-reconciled base; `None` only for an
    /// empty checkpoint), and the same opaque CAS as
    /// [`AppState::ack_cursor`] then applies. The daemon still owns
    /// no cursor semantics — it asks the token to check its target
    /// and compares bytes.
    pub fn ack_cursor_validated(
        &self,
        id: &str,
        expected: Option<&[u8]>,
        validated: &brain_store::ValidatedAck,
    ) -> Result<Session, StoreError> {
        validated.check_checkpoint_target(id, None)?;
        match expected {
            Some(bytes) => {
                if brain_store::Cursor::decode(bytes)? != *validated.checkpoint_base() {
                    return Err(StoreError::StaleCursor(id.to_string()));
                }
            }
            None if *validated.checkpoint_base() != brain_store::Cursor::new() => {
                return Err(StoreError::StaleCursor(id.to_string()));
            }
            None => {}
        }
        let blob = validated.next_cursor().encode();
        self.update_session_inner(id, None, |s| {
            if let (Some(role), Some(gen), Some(agent)) = (&s.role, s.role_generation, &s.agent_id)
            {
                self.registry
                    .check_role_generation(role, agent, gen, Utc::now())?;
            }
            validated.check_checkpoint_target(id, s.agent_id.as_deref())?;
            if s.cursor_blob.as_deref() != expected {
                return Err(StoreError::StaleCursor(id.to_string()));
            }
            s.cursor_blob = Some(blob.clone());
            Ok(())
        })
    }

    /// Publish a validated ack's checkpoint SERIALIZED with
    /// source retirement: the publish runs under the open map's
    /// READ lock — the lock `delete_brain` holds WRITE across
    /// its sweep and file removal (lock order: open, then
    /// sessions) — and first proves every source the token
    /// advances still resolves to the SAME open handle the ack
    /// resolved and settled against (`live`: each source's
    /// local name + handle). A source deleted (evicted) or
    /// deleted-and-recreated (a different handle) since
    /// settlement refuses with [`StoreError::StaleCursor`]
    /// (b149 turn-4 F1): the CAS alone cannot see an in-flight
    /// first ack racing retirement, because the delete sweep
    /// never rewrites checkpoint blobs (675e), so the expected
    /// blob still matches after the source is gone. The
    /// incarnation binding would spend a position published
    /// that way as zero against a recreated log, but the ack
    /// would still have reported success for a dead
    /// incarnation and written its dead position into the
    /// checkpoint; the stale refusal instead makes the caller
    /// re-resolve against current reality, where the retired
    /// incarnation's ids no longer resolve.
    pub async fn ack_cursor_validated_live(
        &self,
        id: &str,
        expected: Option<&[u8]>,
        validated: &brain_store::ValidatedAck,
        live: &[(BrainName, Arc<OpenBrain>)],
    ) -> Result<Session, StoreError> {
        let open = self.open.read().await;
        let committed = self.ack_cursor_validated_live_under(&open, id, expected, validated, live);
        drop(open);
        committed
    }

    /// The retirement read guard: the open map's READ lock, which
    /// `delete_brain`'s WRITE lock cannot cross. A caller that
    /// must act on already-resolved handles without a retirement
    /// landing mid-act (ack settlement, inbox handoff — b149
    /// turn-5 F2/F3) acquires this AFTER every open/resolve step
    /// is done (opens take the write lock) and holds it across
    /// the act, checking liveness through
    /// [`AppState::handles_still_live`] first. While it is held,
    /// no nested `open.read()` may be taken — a queued writer
    /// would fairly block it behind the very retirement the
    /// guard excludes.
    pub async fn retirement_read_guard(
        &self,
    ) -> tokio::sync::RwLockReadGuard<'_, HashMap<BrainName, Arc<OpenBrain>>> {
        self.open.read().await
    }

    /// The EXCLUSIVE settlement guard: the open map's WRITE lock,
    /// held across an ack's receipt settlement and checkpoint
    /// publication (b149 turn-6 F3). The read guard excludes
    /// retirement (`delete_brain`'s write lock) but NOT a
    /// session's first registration, which commits under its own
    /// shared open-map read in
    /// `update_session_validated_with_registration` — a
    /// registration landing between settlement and publication
    /// would refuse the publish on the agent-binding check and
    /// strand the durable receipt behind it. The write lock
    /// serializes binding changes with the whole settle+publish
    /// span, so the ack result, the receipt, and the cursor
    /// always agree. Same no-nested-open rule as the read guard.
    pub async fn settlement_guard(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, HashMap<BrainName, Arc<OpenBrain>>> {
        self.open.write().await
    }

    /// Best-effort sync snapshot of the open brains (uncontended
    /// read only; empty when the open map is busy). Sync callers use
    /// it for read-only derivations like a group's live tail.
    pub(crate) fn open_brains_snapshot(&self) -> Vec<Arc<OpenBrain>> {
        match self.open.try_read() {
            Ok(open) => open.values().cloned().collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Every `(local name, handle)` pair still resolves to that
    /// SAME handle in the guarded open map — a source deleted
    /// (evicted) or deleted-and-recreated (a different handle)
    /// since resolution is not live.
    pub fn handles_still_live(
        open: &HashMap<BrainName, Arc<OpenBrain>>,
        live: &[(BrainName, Arc<OpenBrain>)],
    ) -> bool {
        live.iter()
            .all(|(local, b)| open.get(local).is_some_and(|cur| Arc::ptr_eq(cur, b)))
    }

    /// [`AppState::ack_cursor_validated_live`] under a retirement
    /// read guard the CALLER already holds (acquired before
    /// settlement, so the receipt writes and this publish are
    /// one retirement-free span): the same same-handle proof for
    /// every source the token advances, then the CAS publish —
    /// without re-taking the read lock the guard already proves.
    pub fn ack_cursor_validated_live_under(
        &self,
        open: &HashMap<BrainName, Arc<OpenBrain>>,
        id: &str,
        expected: Option<&[u8]>,
        validated: &brain_store::ValidatedAck,
        live: &[(BrainName, Arc<OpenBrain>)],
    ) -> Result<Session, StoreError> {
        for source in validated.sources() {
            let still_live = live
                .iter()
                .find(|(_, b)| &b.canonical == source)
                .is_some_and(|pair| Self::handles_still_live(open, std::slice::from_ref(pair)));
            if !still_live {
                return Err(StoreError::StaleCursor(id.to_string()));
            }
        }
        self.ack_cursor_validated(id, expected, validated)
    }

    /// Replace one session's durable bus subscriptions (T3b, item
    /// 30): the Subscribe/Unsubscribe/Register merge commits through
    /// the same full-row write-through as every scope mutation, so
    /// the new subscription set is durable before the stream acts
    /// on it — and attachments, write target and cursor ride the
    /// clone VERBATIM (a full-row write that rebuilt them from
    /// defaults would clobber the scope, the known R2 hazard).
    pub fn set_subscriptions(
        &self,
        id: &str,
        subscriptions: Vec<String>,
    ) -> Result<Session, StoreError> {
        // Fence BEFORE mutating session_state (a stale holder changes nothing).
        let prior = self.session(id);
        if let (Some(role), Some(gen), Some(agent)) =
            (&prior.role, prior.role_generation, &prior.agent_id)
        {
            self.registry
                .check_role_generation(role, agent, gen, Utc::now())?;
        }
        // Single-transaction session_state + role_state via persist.
        let sess = self.update_session(id, |s| s.subscriptions = subscriptions)?;
        Ok(sess)
    }

    /// `update_session` with an optional registration committed in
    /// the SAME registry transaction as the proposed scope
    /// (`Registry::register_and_commit_session_with`): a labelled
    /// attach whose scope write aborts must not leave a fresh
    /// heartbeat (or a cleared `ended_at`) over the old scope. The
    /// seed is selected INSIDE that transaction from the durable
    /// pre-registration row: if `end` committed after this session
    /// was cached (e.g. while the attach was opening brains), the
    /// resumed session rebuilds its scope from the durable row
    /// even on a cache hit — cursor and subscriptions preserved,
    /// old attachments/write target cleared unless `f` explicitly
    /// re-requests them. The returned session carries the
    /// transaction's assigned-or-resumed `agent_id` and its
    /// EFFECTIVE committed heartbeat (prior `ended_at` included),
    /// never an activity computed from the local clock alone.
    ///
    /// The mutation is FALLIBLE: an `Err` from `f` aborts the whole
    /// update — on the labelled path it propagates out of the
    /// register+scope build closure, so the registry transaction
    /// rolls back before registration, scope persistence, or cache
    /// publication; on the plain path it returns before persist and
    /// publish. A refusal decided from the FINAL proposed scope
    /// (e.g. write-target coverage against a rebuilt seed) therefore
    /// leaves the durable row and the in-memory map exactly as they
    /// were — never a refusal ack over a committed mutation.
    fn update_session_inner(
        &self,
        id: &str,
        register: Option<&RegisterAgent>,
        f: impl FnOnce(&mut Session) -> Result<(), StoreError>,
    ) -> Result<Session, StoreError> {
        let mut sessions = self.sessions.lock().unwrap();
        let now = Utc::now();
        self.expire_locked(&mut sessions, now);
        if let Some(input) = register {
            let cached = sessions.get(id).cloned();
            let lease = Duration::from_secs(self.config.daemon.session_ttl_secs);
            let (registration, mut proposed, final_state) = self
                .registry
                .register_and_commit_session_with_role_state(input, lease, move |prior| {
                    let ended = prior
                        .and_then(|r| r.agent.as_ref())
                        .is_some_and(|a| a.ended_at.is_some());
                    let mut proposed = match (cached, prior) {
                        (Some(existing), _) if !ended => existing,
                        (_, Some(restored)) => rebuild_seed(restored),
                        (_, None) => Session::default(),
                    };
                    f(&mut proposed)?;
                    let activity = next_activity(proposed.last_heartbeat_at, now);
                    proposed.last_seen = Some(Instant::now());
                    proposed.last_heartbeat_at = Some(activity);
                    let stored = stored_state(id, &proposed, activity);
                    Ok((stored, proposed))
                })?;
            proposed.agent_id = Some(registration.agent_id.clone());
            // Role claim/release already landed in the registration
            // transaction; mirror its outcome exactly.
            proposed.subscriptions = final_state.subscriptions.clone();
            proposed.cursor_blob = final_state.cursor_blob.clone();
            if let Some(b) = &registration.role_binding {
                proposed.role = Some(b.role.clone());
                proposed.role_generation = Some(b.claim_generation);
            } else {
                proposed.role = None;
                proposed.role_generation = None;
            }
            proposed.last_heartbeat_at = Some(registration.last_heartbeat_at);
            sessions.insert(id.to_string(), proposed.clone());
            return Ok(proposed);
        }
        let mut proposed = match sessions.get(id).cloned() {
            Some(existing) => existing,
            None => self.seed_for_rebuild(id)?,
        };
        f(&mut proposed)?;
        let activity = next_activity(proposed.last_heartbeat_at, now);
        proposed.last_seen = Some(Instant::now());
        proposed.last_heartbeat_at = Some(activity);
        match self.persist(id, &proposed, activity, true) {
            Ok(()) => {}
            // Ended after caching: evict so the id stops reporting
            // Live and no zombie scope is acknowledged.
            Err(e @ StoreError::SessionEnded(_)) => {
                sessions.remove(id);
                return Err(e);
            }
            Err(e) => return Err(e),
        }
        sessions.insert(id.to_string(), proposed.clone());
        Ok(proposed)
    }

    /// `update_session` for the attach commit: every exact brain in
    /// `require` is revalidated at persist time under the open map's
    /// READ lock — the same lock `delete_brain` holds WRITE across
    /// its sweep and file removal (lock order: open, then sessions,
    /// everywhere). An attach that opened its brain and then paused
    /// while delete completed therefore refuses here instead of
    /// persisting a target for a partition that no longer exists;
    /// one that commits first is swept by the delete that follows.
    pub async fn update_session_validated(
        &self,
        id: &str,
        require: &[BrainName],
        f: impl FnOnce(&mut Session),
    ) -> Result<Session, StoreError> {
        self.update_session_validated_with_registration(id, require, None, |s| {
            f(s);
            Ok(())
        })
        .await
    }

    /// `update_session_validated` carrying an optional registration
    /// into the atomic register+scope commit (labelled attach). The
    /// mutation is fallible (see `update_session_inner`): an `Err`
    /// aborts inside the transaction, before any registration,
    /// scope write, or cache publication.
    pub async fn update_session_validated_with_registration(
        &self,
        id: &str,
        require: &[BrainName],
        register: Option<&RegisterAgent>,
        f: impl FnOnce(&mut Session) -> Result<(), StoreError>,
    ) -> Result<Session, StoreError> {
        let open = self.open.read().await;
        for name in require {
            let exists =
                open.contains_key(name) || self.home.brain_dir(name).join(STATE_DB).is_file();
            if !exists {
                return Err(StoreError::BrainNotFound(name.to_string()));
            }
        }
        let committed = self.update_session_inner(id, register, f);
        drop(open);
        // M4 (item 43) fire-after-commit presence hook: the
        // register+scope transaction has landed, so the session's
        // attached spaces get their ONE `registered` presence_delta
        // each. Deliberately AFTER the commit and outside every lock
        // above (emission opens brains); a delta failure is logged
        // inside `emit_presence_delta` and never fails the
        // registration the caller is about to acknowledge.
        if register.is_some() {
            if let Ok(session) = &committed {
                self.emit_presence_delta(id, session, crate::bus::PresenceChange::Registered)
                    .await;
            }
        }
        committed
    }

    /// End one registered agent (the state.rs lifecycle half of the
    /// M4 presence contract): the registry `end` commits FIRST;
    /// only a real end (not unknown / already-ended) then evicts
    /// the cached session and emits the ONE `ended` presence_delta
    /// per space the session was attached to at that moment,
    /// snapshotted before the commit. `Ok(false)` mirrors
    /// `Registry::end` and emits nothing. Delta failures never fail
    /// the end (`emit_presence_delta` logs loudly instead) — the
    /// derived roster is the truth either way.
    pub async fn end_agent(&self, agent_id: &str) -> Result<bool, StoreError> {
        // Turn-8 F2: the end commit + eviction serialize with
        // ack settlement under the EXCLUSIVE settlement guard
        // (open, then sessions — the lock order everywhere).
        // An ack mid-span (receipt settled, checkpoint not yet
        // published) therefore commits in full before the end
        // lands; an end that wins the guard first is seen by
        // the ack's under-guard `checkpoint_session` check,
        // which refuses receipt-free. The snapshot is taken
        // inside the guard so it names the session as the
        // settled ack left it. The guard is released BEFORE
        // the presence emit below, which opens brains.
        let snapshot: Option<(String, Session)>;
        {
            let open = self.settlement_guard().await;
            snapshot = self
                .registry
                .restore_all()?
                .into_iter()
                .find(|r| r.agent.as_ref().is_some_and(|a| a.agent_id == agent_id))
                .map(|restored| {
                    let session_id = restored.session_id.clone();
                    let session = self
                        .sessions
                        .lock()
                        .unwrap()
                        .get(&session_id)
                        .cloned()
                        .unwrap_or_else(|| session_from_restored(&restored));
                    (session_id, session)
                });
            if !self.registry.end(agent_id, Utc::now())? {
                return Ok(false);
            }
            if let Some((session_id, _)) = &snapshot {
                self.sessions.lock().unwrap().remove(session_id);
                self.bus_sessions.forget_session(session_id);
            }
            // An ended agent releases its group assignments and leaves
            // every group (volatile state only; durable group
            // checkpoints are untouched).
            self.end_group_member(agent_id);
            // 2f7b turn-2 F4: agent end is a recovery boundary
            // too — an incomplete settlement this agent left
            // behind (failed retraction, daemon exit) finishes
            // against the retained checkpoint instead of
            // stranding a presented receipt past the end. Under
            // this same exclusive guard (2f7b t3 F2), so no
            // in-flight ack's span is observed half-published.
            for brain in open.values() {
                if let Err(e) = self.recover_pending_presented_for_brain(&open, brain) {
                    tracing::error!(brain = %brain.canonical, error = %e, "settlement recovery refused at agent end; journal kept");
                }
            }
        }
        match snapshot {
            Some((session_id, session)) => {
                self.emit_presence_delta(&session_id, &session, crate::bus::PresenceChange::Ended)
                    .await;
            }
            None => {
                tracing::error!(
                    agent = %agent_id,
                    "presence_delta: ended agent had no restored row; ended delta not emitted"
                );
            }
        }
        Ok(true)
    }

    /// Write-through one session to the registry. Callers hold the
    /// sessions lock, so the SQL row commits before the in-memory
    /// clone is published or returned and no stale clone can
    /// overwrite a newer row. Failures PROPAGATE: scope mutations
    /// refuse rather than acknowledge a target a restart would undo.
    /// With `heartbeat`, the agent heartbeat + presence event +
    /// scope commit as ONE registry transaction (`commit_session`)
    /// and an ended agent refuses — a split commit could strand a
    /// fresh heartbeat over the old scope and revive an expired
    /// session's target on restart.
    fn persist(
        &self,
        id: &str,
        s: &Session,
        updated_at: DateTime<Utc>,
        heartbeat: bool,
    ) -> Result<(), StoreError> {
        let stored = stored_state(id, s, updated_at);
        if heartbeat {
            // Single-transaction heartbeat + session_state + role_state,
            // generation-fenced when the session carries a role (A4).
            let lease = Duration::from_secs(self.config.daemon.session_ttl_secs);
            match (&s.role, s.role_generation) {
                (Some(role), Some(gen)) => self.registry.commit_session_fenced(
                    &stored,
                    s.agent_id.as_deref(),
                    Some((role.as_str(), gen)),
                    lease,
                ),
                _ => {
                    self.registry
                        .commit_session_fenced(&stored, s.agent_id.as_deref(), None, lease)
                }
            }
        } else {
            self.registry.upsert_state(&stored)
        }
    }

    /// Is this partition currently open or present on disk? The
    /// attach commit uses it to tell an observed exact target
    /// (revalidate at persist time) from an initially absent,
    /// prefix-covered future target (bind now, usable once created).
    pub async fn partition_exists(&self, name: &BrainName) -> bool {
        self.open.read().await.contains_key(name)
            || self.home.brain_dir(name).join(STATE_DB).is_file()
    }

    /// Expired vs never-seen vs live, against the retained registry
    /// rows — the loud rebuild signal for a restarted client. The
    /// sessions lock is held across the registry read, so the
    /// classification is atomic against concurrent commits (which
    /// hold the same lock across their persist): an id going
    /// NeverSeen -> Live can never be misreported Expired. A
    /// registry read error surfaces as `Err` (unknown state), never
    /// as NeverSeen — absence requires a successful empty lookup.
    pub fn restore_status(&self, id: &str) -> Result<RestoreStatus, StoreError> {
        let mut sessions = self.sessions.lock().unwrap();
        self.expire_locked(&mut sessions, Utc::now());
        if sessions.contains_key(id) {
            // A session cached before its agent was ended must not
            // keep reporting Live off the stale memory entry alone.
            if let Some(restored) = self.registry.restore(id)? {
                if restored
                    .agent
                    .as_ref()
                    .is_some_and(|a| a.ended_at.is_some())
                {
                    sessions.remove(id);
                    return Ok(RestoreStatus::Expired);
                }
            }
            return Ok(RestoreStatus::Live);
        }
        match self.registry.restore(id)? {
            Some(_) => Ok(RestoreStatus::Expired),
            None => Ok(RestoreStatus::NeverSeen),
        }
    }

    /// The roster at `now` (R3): every registered agent with the
    /// frozen presence derivation (present = not ended AND heartbeat
    /// age < session TTL — `AgentRow::is_present`), joined with its
    /// durable session scope. Reads the registry, the authoritative
    /// rows — never the in-memory map, so a stale-but-retained agent
    /// still lists (not present) with the scope it would rebuild from.
    pub fn roster_at(&self, now: DateTime<Utc>) -> Result<Vec<RosterEntry>, StoreError> {
        let ttl = Duration::from_secs(self.config.daemon.session_ttl_secs);
        let states: HashMap<String, brain_store::SessionState> = self
            .registry
            .restore_all()?
            .into_iter()
            .filter_map(|r| r.state.map(|s| (r.session_id, s)))
            .collect();
        let mut roles: HashMap<String, Vec<brain_store::RoleBinding>> = HashMap::new();
        for r in self.registry.role_bindings()? {
            roles.entry(r.agent_id.clone()).or_default().push(r);
        }
        let live_wake: HashMap<String, (bool, Option<String>)> = {
            let mut sessions = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
            self.expire_locked(&mut sessions, now);
            sessions
                .iter()
                .map(|(sid, s)| (sid.clone(), (s.wake_capable, s.wake_adapter.clone())))
                .collect()
        };
        let last_outcomes: HashMap<String, String> = {
            let outcomes = self.wake_outcomes.lock().unwrap_or_else(|p| p.into_inner());
            outcomes
                .iter()
                .filter_map(|(sid, list)| {
                    list.back()
                        .map(|r| (sid.clone(), r.outcome.as_str().to_string()))
                })
                .collect()
        };
        self.registry
            .roster_rows()?
            .into_iter()
            .map(|agent| {
                let roles_for_agent = roles.get(&agent.agent_id).cloned().unwrap_or_default();
                let present = agent.is_present(now, ttl);
                let (attachments, write_target, subscriptions) = match states.get(&agent.session_id)
                {
                    Some(st) => (
                        st.attachments
                            .iter()
                            .map(|a| Attachment {
                                spec: a.spec.clone(),
                                window: a.window,
                            })
                            .collect(),
                        st.write_target.clone(),
                        st.subscriptions.clone(),
                    ),
                    None => (Vec::new(), None, Vec::new()),
                };
                let (wake_capable, wake_adapter, wake_last_outcome) = {
                    let (snap_capable, snap_adapter) = live_wake
                        .get(&agent.session_id)
                        .cloned()
                        .unwrap_or((false, None));
                    let last = last_outcomes.get(&agent.session_id).cloned();
                    // Roster truth (A6): seam-only sessions cannot
                    // be woken, even though their session record
                    // stays wake-eligible for DeferredToSeam.
                    let capable = snap_capable
                        && snap_adapter
                            .as_deref()
                            .is_some_and(|a| !a.is_empty() && a != "seam");
                    (capable, snap_adapter, last)
                };
                Ok(RosterEntry {
                    agent,
                    present,
                    attachments,
                    write_target,
                    subscriptions,
                    roles: roles_for_agent,
                    wake_capable,
                    wake_adapter,
                    wake_last_outcome,
                })
            })
            .collect()
    }

    /// Wall-clock expiry: the persisted `last_heartbeat_at` against
    /// the session TTL. Dropping from memory never deletes the
    /// registry row (retention is prune's job), so an expired id
    /// stays distinguishable from a never-seen one.
    fn expire_locked(&self, sessions: &mut HashMap<String, Session>, now: DateTime<Utc>) {
        let ttl =
            chrono::Duration::from_std(Duration::from_secs(self.config.daemon.session_ttl_secs))
                .unwrap_or(chrono::Duration::MAX);
        sessions.retain(|id, s| {
            let live = s
                .last_heartbeat_at
                .is_none_or(|t| now.signed_duration_since(t) < ttl);
            if !live {
                self.bus_sessions.release_expired(id);
            }
            live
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

    // Compacting a long backlog takes minutes. It holds up the brain being
    // opened, and no other.
    #[tokio::test(flavor = "multi_thread")]
    async fn compacting_one_brain_at_open_leaves_the_others_available() {
        let home = tempfile::tempdir().unwrap();
        let (big, small) = (
            BrainName::parse("backlog").unwrap(),
            BrainName::parse("quiet").unwrap(),
        );
        let fragments = |b: Arc<OpenBrain>| async move {
            b.knowledge.footprint().await.unwrap().state_index.fragments
        };
        {
            let st = open_state(home.path());
            for name in [&big, &small] {
                st.create_brain(name, "a brain for the compaction test")
                    .await
                    .unwrap();
            }
            let b = st.brain(&big).await.unwrap();
            for i in 0..=brain_store::MAINTENANCE_FRAGMENT_THRESHOLD {
                b.knowledge
                    .upsert_state_projection(&brain_store::StateRow {
                        row_ref: format!("items:{i}"),
                        text: format!("item {i}"),
                        dense: Some(vec![0.5; 64]),
                        colbert: None,
                        colbert_tokens: 0,
                        description_hash: "h".into(),
                        embedded_at: "2026-01-01T00:00:00Z".into(),
                    })
                    .await
                    .unwrap();
            }
            assert!(fragments(b).await > brain_store::MAINTENANCE_FRAGMENT_THRESHOLD);
        }

        let st = open_state(home.path());
        let (paused_tx, paused) = tokio::sync::oneshot::channel();
        let (resume, resume_rx) = tokio::sync::oneshot::channel();
        BEFORE_COMPACTION_PAUSE
            .lock()
            .unwrap()
            .insert(big.to_string(), (paused_tx, resume_rx));
        let opening = tokio::spawn({
            let (st, big) = (st.clone(), big.clone());
            async move { st.brain(&big).await.map(|_| ()) }
        });
        paused.await.unwrap();
        let other = tokio::time::timeout(std::time::Duration::from_secs(5), st.brain(&small)).await;
        resume.send(()).unwrap();
        opening.await.unwrap().unwrap();
        other
            .expect("another brain's open waits for this one's compaction")
            .unwrap();
        // The backlog itself is gone once the open returns.
        assert!(fragments(st.brain(&big).await.unwrap()).await < 10);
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
            st.update_session("sess-a", attach_alpha).unwrap();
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
        assert_eq!(st.restore_status("sess-a").unwrap(), RestoreStatus::Live);
        // A read of an unknown id fabricates no row.
        let _ = st.session("ghost");
        assert_eq!(
            st.restore_status("ghost").unwrap(),
            RestoreStatus::NeverSeen
        );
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
        assert_eq!(
            st.restore_status("sess-old").unwrap(),
            RestoreStatus::Expired
        );
        assert_eq!(
            st.restore_status("never-seen").unwrap(),
            RestoreStatus::NeverSeen
        );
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
        assert_eq!(
            st.restore_status("sess-dead").unwrap(),
            RestoreStatus::Expired
        );
        assert!(st.session("sess-dead").write_target.is_none());
    }

    fn open_state_ttl(home: &std::path::Path, ttl_secs: u64) -> Arc<AppState> {
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        config.daemon.session_ttl_secs = ttl_secs;
        AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
    }

    fn seed_state(home: &std::path::Path, state: StoredState) {
        let reg = Registry::open(&home.join("registry.sqlite")).unwrap();
        reg.upsert_state(&state).unwrap();
    }

    /// Fault injection: every session_state write aborts until the
    /// triggers are dropped (a real SQLite failure at the seam).
    fn fail_state_writes(home: &std::path::Path, on: bool) {
        let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
        if on {
            conn.execute_batch(
                "CREATE TRIGGER fail_state_ins BEFORE INSERT ON session_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END; \
                 CREATE TRIGGER fail_state_upd BEFORE UPDATE ON session_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END;",
            )
            .unwrap();
        } else {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS fail_state_ins; DROP TRIGGER IF EXISTS fail_state_upd;",
            )
            .unwrap();
        }
    }

    #[test]
    fn n2_fenced_holder_stays_fenced_and_reattach_without_role_releases() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let input = RegisterAgent {
            session_id: "sess-r".into(),
            role: Some("dev/reviewer".into()),
            ..Default::default()
        };
        let s = st
            .update_session_inner("sess-r", Some(&input), |_| Ok(()))
            .unwrap();
        assert_eq!(s.role_generation, Some(1));
        let agent = s.agent_id.clone().unwrap();
        // Takeover by another agent bumps the generation.
        let other = st
            .registry
            .register(
                &RegisterAgent {
                    session_id: "sess-other".into(),
                    ..Default::default()
                },
                Utc::now(),
            )
            .unwrap();
        st.registry
            .claim_role(
                "dev/reviewer",
                &other,
                "sess-other",
                None,
                Utc::now(),
                std::time::Duration::from_secs(3600),
                true,
            )
            .unwrap();
        // Late ack + subscription change refuse, and the witness is
        // NOT disarmed by the heartbeat touch inside session().
        let blob = brain_store::Cursor::new().encode();
        assert!(matches!(
            st.ack_cursor("sess-r", None, blob),
            Err(StoreError::RoleFenced { .. })
        ));
        let _ = st.session("sess-r");
        assert_eq!(
            st.session_snapshot("sess-r").role.as_deref(),
            Some("dev/reviewer"),
            "fenced witness must stay armed"
        );
        assert!(st
            .set_subscriptions("sess-r", vec!["plan/".into()])
            .is_err());
        let _ = agent;
        // Re-attach without a role clears the witness and succeeds.
        let input2 = RegisterAgent {
            session_id: "sess-r".into(),
            ..Default::default()
        };
        let s2 = st
            .update_session_inner("sess-r", Some(&input2), |_| Ok(()))
            .unwrap();
        assert!(s2.role.is_none());
    }

    #[test]
    fn n2_restart_rehydrated_fenced_holder_still_refuses_ack() {
        let home = tempfile::tempdir().unwrap();
        {
            let st = open_state(home.path());
            let input = RegisterAgent {
                session_id: "sess-r".into(),
                role: Some("dev/reviewer".into()),
                ..Default::default()
            };
            st.update_session_inner("sess-r", Some(&input), |_| Ok(()))
                .unwrap();
            let other = st
                .registry
                .register(
                    &RegisterAgent {
                        session_id: "sess-other".into(),
                        ..Default::default()
                    },
                    Utc::now(),
                )
                .unwrap();
            st.registry
                .claim_role(
                    "dev/reviewer",
                    &other,
                    "sess-other",
                    None,
                    Utc::now(),
                    std::time::Duration::from_secs(3600),
                    true,
                )
                .unwrap();
        }
        // Restart: the persisted witness rehydrates and still fences.
        let st = open_state(home.path());
        assert_eq!(
            st.session_snapshot("sess-r").role.as_deref(),
            Some("dev/reviewer")
        );
        let blob = brain_store::Cursor::new().encode();
        assert!(matches!(
            st.ack_cursor("sess-r", None, blob),
            Err(StoreError::RoleFenced { .. })
        ));
    }

    // H1: reattaching an expired session preserves its retained cursor
    // while its old attach scope stays cleared.
    #[test]
    fn expired_reattach_preserves_cursor_and_clears_scope() {
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-old".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("plan/foo").unwrap()),
                subscriptions: vec!["bus/".into()],
                cursor_blob: Some(vec![9, 8, 7]),
                updated_at: old,
            },
        );
        {
            let st = open_state(home.path());
            assert_eq!(
                st.restore_status("sess-old").unwrap(),
                RestoreStatus::Expired
            );
            let s = st
                .update_session("sess-old", |s| {
                    s.attachments.push(Attachment {
                        spec: NameSpec::parse("toolbox").unwrap(),
                        window: None,
                    });
                    s.write_target = Some(BrainName::parse("toolbox").unwrap());
                })
                .unwrap();
            assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
            assert_eq!(s.attachments.len(), 1, "old scope stays cleared");
            assert_eq!(s.write_target, Some(BrainName::parse("toolbox").unwrap()));
        }
        let st = open_state(home.path());
        let s = st.session("sess-old");
        assert_eq!(s.cursor_blob.as_deref(), Some(&[9u8, 8, 7][..]));
        assert_eq!(s.attachments.len(), 1);
        assert!(!s.covers(&BrainName::parse("plan/foo").unwrap()));
    }

    // H2: a failed registry write refuses the scope mutation — no ack,
    // no in-memory publish, and the old target survives a restart.
    #[test]
    fn failed_persist_refuses_update_and_restart_keeps_old_target() {
        let home = tempfile::tempdir().unwrap();
        {
            let st = open_state(home.path());
            st.update_session("sess-a", attach_alpha).unwrap();
            fail_state_writes(home.path(), true);
            let err = st.update_session("sess-a", |s| {
                s.write_target = Some(BrainName::parse("toolbox").unwrap());
            });
            assert!(err.is_err(), "persist failure must refuse: {err:?}");
            fail_state_writes(home.path(), false);
            assert_eq!(
                st.session("sess-a").write_target,
                Some(BrainName::parse("plan/foo").unwrap()),
                "failed commit must not publish in memory"
            );
        }
        let st = open_state(home.path());
        assert_eq!(
            st.session("sess-a").write_target,
            Some(BrainName::parse("plan/foo").unwrap())
        );
    }

    // M (ended): an ordinary attach cannot resurrect an ended id; it
    // stays expired until explicit re-registration clears ended_at.
    #[test]
    fn ended_session_refuses_ordinary_attach_until_reregister() {
        let home = tempfile::tempdir().unwrap();
        let now = Utc::now();
        {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            let agent = reg
                .register(
                    &RegisterAgent {
                        session_id: "sess-dead".into(),
                        ..Default::default()
                    },
                    now,
                )
                .unwrap();
            reg.end(&agent, now).unwrap();
            reg.upsert_state(&StoredState {
                session_id: "sess-dead".into(),
                attachments: vec![],
                write_target: Some(BrainName::parse("toolbox").unwrap()),
                subscriptions: vec![],
                cursor_blob: Some(vec![1]),
                updated_at: now,
            })
            .unwrap();
        }
        let st = open_state(home.path());
        let err = st.update_session("sess-dead", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::parse("toolbox").unwrap(),
                window: None,
            });
        });
        assert!(err.is_err(), "ended id must refuse attach: {err:?}");
        assert_eq!(
            st.restore_status("sess-dead").unwrap(),
            RestoreStatus::Expired
        );
        assert!(st.session("sess-dead").write_target.is_none());
        drop(st);
        // Still expired after reopen (no zombie scope was acknowledged).
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-dead").unwrap(),
            RestoreStatus::Expired
        );
        // Explicit re-registration is the resume path.
        st.registry
            .register(
                &RegisterAgent {
                    session_id: "sess-dead".into(),
                    ..Default::default()
                },
                Utc::now(),
            )
            .unwrap();
        let s = st
            .update_session("sess-dead", |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                });
            })
            .unwrap();
        assert_eq!(s.attachments.len(), 1);
        assert_eq!(s.cursor_blob.as_deref(), Some(&[1u8][..]));
    }

    // M (backdated touch): in-memory activity is max(prior, now) — a
    // touch behind the durable timestamp must not move expiry earlier.
    #[test]
    fn backdated_touch_keeps_latest_activity() {
        let home = tempfile::tempdir().unwrap();
        let future = Utc::now() + chrono::Duration::hours(2);
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-future".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                }],
                write_target: None,
                subscriptions: vec![],
                cursor_blob: None,
                updated_at: future,
            },
        );
        let st = open_state(home.path());
        let s = st.session("sess-future");
        assert_eq!(s.last_heartbeat_at, Some(future));
        let s = st
            .update_session("sess-future", |s| s.subscriptions = vec!["bus/".into()])
            .unwrap();
        assert_eq!(s.last_heartbeat_at, Some(future));
        let row = st
            .registry
            .restore("sess-future")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(row.updated_at, future);
        assert_eq!(row.subscriptions, ["bus/"]);
    }

    // Turn-5 (2): a backdated labelled re-registration must publish
    // the heartbeat SQLite actually committed (which includes the
    // prior `ended_at`), so live and reopened expiry agree at the
    // earlier boundary the rolled-back clock would imply.
    #[test]
    fn backdated_reregistration_publishes_committed_heartbeat() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_ttl(home.path(), 3600);
        let active = Utc::now() - chrono::Duration::minutes(10);
        let ended = Utc::now() + chrono::Duration::hours(2);
        let agent = st
            .registry
            .register(
                &RegisterAgent {
                    session_id: "sess-rollback".into(),
                    ..Default::default()
                },
                active,
            )
            .unwrap();
        st.registry
            .upsert_state(&StoredState {
                session_id: "sess-rollback".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("toolbox").unwrap()),
                subscriptions: vec!["bus/".into()],
                cursor_blob: Some(vec![4, 5]),
                updated_at: active,
            })
            .unwrap();
        st.registry.end(&agent, ended).unwrap();
        // Resume at the rolled-back wall clock via labelled
        // registration, explicitly re-requesting toolbox.
        let input = RegisterAgent {
            session_id: "sess-rollback".into(),
            harness: Some("muse".into()),
            ..Default::default()
        };
        let s = st
            .update_session_inner("sess-rollback", Some(&input), |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                });
                s.write_target = Some(BrainName::parse("toolbox").unwrap());
                Ok(())
            })
            .unwrap();
        assert_eq!(s.agent_id.as_deref(), Some(agent.as_str()));
        assert_eq!(
            s.last_heartbeat_at,
            Some(ended),
            "cache must publish the committed heartbeat incl. ended_at"
        );
        assert_eq!(s.cursor_blob.as_deref(), Some(&[4u8, 5][..]));
        let row = st
            .registry
            .restore("sess-rollback")
            .unwrap()
            .unwrap()
            .agent
            .unwrap();
        assert_eq!(row.last_heartbeat_at, ended);
        // At ended-30m the rolled-back activity (~ended-2h) would be
        // 90m old — past the 1h TTL — while the committed activity
        // is still in the future. Live and reopened must agree.
        let boundary = ended - chrono::Duration::minutes(30);
        let live = st.session_at("sess-rollback", boundary);
        assert_eq!(
            live.write_target,
            Some(BrainName::parse("toolbox").unwrap()),
            "live cache must not expire at the earlier boundary"
        );
        drop(st);
        let st = open_state_ttl(home.path(), 3600);
        let reopened = st.session_at("sess-rollback", boundary);
        assert_eq!(reopened.write_target, live.write_target);
        assert_eq!(reopened.last_heartbeat_at, Some(ended));
    }

    // M (restore_status): a registry read error surfaces as an error,
    // never as NeverSeen (absence requires a successful empty lookup).
    #[test]
    fn restore_status_surfaces_registry_errors() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        {
            let conn = rusqlite::Connection::open(home.path().join("registry.sqlite")).unwrap();
            conn.execute(
                "INSERT INTO session_state (session_id, attachments_json, updated_at) \
                 VALUES ('sess-bad', 'not json', ?1)",
                [Utc::now().to_rfc3339()],
            )
            .unwrap();
        }
        assert!(
            st.restore_status("sess-bad").is_err(),
            "corrupt row must be an unknown-state error, not NeverSeen"
        );
        assert_eq!(
            st.restore_status("sess-never").unwrap(),
            RestoreStatus::NeverSeen
        );
    }

    // M (delete retained): delete clears the exact name from RETAINED
    // registry rows too (prefix + cursor + activity preserved), so a
    // later TTL raise cannot rehydrate the deleted target.
    #[tokio::test]
    async fn delete_clears_retained_registry_rows() {
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-retained".into(),
                attachments: vec![
                    AttachmentState {
                        spec: NameSpec::parse("plan/").unwrap(),
                        window: Some(None),
                    },
                    AttachmentState {
                        spec: NameSpec::parse("doomed").unwrap(),
                        window: None,
                    },
                ],
                write_target: Some(BrainName::parse("doomed").unwrap()),
                subscriptions: vec![],
                cursor_blob: Some(vec![1, 2]),
                updated_at: old,
            },
        );
        {
            let st = open_state(home.path()); // 24h TTL: retained, not live
            assert_eq!(
                st.restore_status("sess-retained").unwrap(),
                RestoreStatus::Expired
            );
            st.create_brain(&BrainName::parse("doomed").unwrap(), "x")
                .await
                .unwrap();
            st.delete_brain(&BrainName::parse("doomed").unwrap())
                .await
                .unwrap();
            let row = st
                .registry
                .restore("sess-retained")
                .unwrap()
                .unwrap()
                .state
                .unwrap();
            assert_eq!(row.attachments.len(), 1, "exact gone, prefix stays");
            assert_eq!(row.attachments[0].spec.to_string(), "plan/");
            assert_eq!(row.write_target, None);
            assert_eq!(row.cursor_blob.as_deref(), Some(&[1u8, 2][..]));
            assert_eq!(row.updated_at, old, "activity timestamp preserved");
        }
        // Reopen with a 48h TTL: the session rehydrates WITHOUT doomed.
        let st = open_state_ttl(home.path(), 48 * 3600);
        let s = st.session("sess-retained");
        assert_eq!(s.attachments.len(), 1);
        assert_eq!(s.write_target, None);
        assert_eq!(s.cursor_blob.as_deref(), Some(&[1u8, 2][..]));
    }

    // Codex 675e turn-3 (items 20/25): a FAILED source deletion
    // must not erase a retained (expired) session's recovery
    // position. The checkpoint blob rides the delete sweep
    // byte-identical — brain-store binds each position to its
    // source incarnation, so a surviving original keeps its
    // position and only a recreated source restarts at zero.
    // Force the unlink itself to fail (read-only brain dir),
    // reopen the daemon, and check the retained row.
    #[cfg(unix)]
    #[tokio::test]
    async fn failed_delete_preserves_retained_cursor_checkpoint() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = tempfile::tempdir().unwrap();
        let blob: Vec<u8> =
            br#"{"v":1,"pos":{"tester/testhost/doomed":3,"tester/testhost/keeper":5}}"#.to_vec();
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-retained".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("doomed").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("doomed").unwrap()),
                subscriptions: vec![],
                cursor_blob: Some(blob.clone()),
                updated_at: Utc::now() - chrono::Duration::hours(25),
            },
        );
        let doomed = BrainName::parse("doomed").unwrap();
        let dir;
        {
            let st = open_state(home.path()); // 24h TTL: retained, not live
            assert_eq!(
                st.restore_status("sess-retained").unwrap(),
                RestoreStatus::Expired
            );
            st.create_brain(&doomed, "x").await.unwrap();
            dir = st.home.brain_dir(&doomed);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let err = st.delete_brain(&doomed).await.unwrap_err();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                dir.join(STATE_DB).is_file(),
                "the unlink was forced to fail ({err}); the source survives"
            );
        }
        // Reopen (the daemon restart in the finding): the retained
        // row's checkpoint is byte-identical, doomed AND keeper.
        let st = open_state(home.path());
        let row = st
            .registry
            .restore("sess-retained")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(
            row.cursor_blob.as_deref(),
            Some(blob.as_slice()),
            "a failed delete never erases the recovery checkpoint"
        );
        assert!(
            dir.join(STATE_DB).is_file(),
            "the original source is still present after reopen"
        );
    }

    // D1 (item 27): the kind argument lands in the new partition's
    // manifest at creation; the legacy entry point stays Plain.
    #[tokio::test]
    async fn create_brain_with_kind_stamps_the_manifest() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let space = st
            .create_brain_with_kind(
                &BrainName::parse("team").unwrap(),
                "s",
                &PartitionKind::Space,
            )
            .await
            .unwrap();
        assert_eq!(
            space.partition.partition_kind().unwrap(),
            PartitionKind::Space
        );
        let bundle_kind = PartitionKind::Bundle {
            space: BrainName::parse("team").unwrap(),
        };
        let bundle = st
            .create_brain_with_kind(&BrainName::parse("plan/run").unwrap(), "b", &bundle_kind)
            .await
            .unwrap();
        assert_eq!(bundle.partition.partition_kind().unwrap(), bundle_kind);
        let plain = st
            .create_brain(&BrainName::parse("notes").unwrap(), "x")
            .await
            .unwrap();
        assert_eq!(
            plain.partition.partition_kind().unwrap(),
            PartitionKind::Plain
        );
    }

    // ── D3 (item 39): gated bundle closeout ──────────────────────────

    fn d3_ulid(seed: &str) -> String {
        brain_store::bus::source_event_id_for_version(seed)
    }

    async fn d3_space_and_bundle(st: &Arc<AppState>) -> (BrainName, BrainName) {
        let space = BrainName::parse("team").unwrap();
        let bundle = BrainName::parse("plan/run").unwrap();
        st.create_brain_with_kind(&space, "s", &PartitionKind::Space)
            .await
            .unwrap();
        st.create_brain_with_kind(
            &bundle,
            "b",
            &PartitionKind::Bundle {
                space: space.clone(),
            },
        )
        .await
        .unwrap();
        (space, bundle)
    }

    fn d3_add_item(st: &AppState, brain: &Arc<OpenBrain>, title: &str, status: &str) -> i64 {
        let _ = st;
        let item = brain
            .partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: title.into(),
                    ..Default::default()
                },
                "tester",
            )
            .unwrap();
        if status != "open" {
            brain
                .partition
                .ledger()
                .update(
                    item.id,
                    &brain_store::ItemUpdate {
                        status: Some(status.into()),
                        actor: "tester".into(),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        item.id
    }

    fn d3_closeout_events(space: &Arc<OpenBrain>) -> Vec<brain_store::Event> {
        space
            .partition
            .bus()
            .after(0, 10_000)
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.class == brain_store::EventClass::Completion && e.body.contains("plan/run")
            })
            .collect()
    }

    // (a) A bundle with an in_progress item refuses naming counts,
    // brain + sessions intact; finishing the item lets it delete.
    // A plain brain with the same item deletes exactly as today.
    #[tokio::test]
    async fn d3_bundle_with_in_progress_item_refuses_then_deletes_when_done() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        let b = st.brain(&bundle).await.unwrap();
        let id = d3_add_item(&st, &b, "running work", "in_progress");
        st.update_session("sess-d3", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::Exact(bundle.clone()),
                window: None,
            });
            s.write_target = Some(bundle.clone());
        })
        .unwrap();
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("in_progress=1"), "{err}");
        assert!(
            home.path().join("brains/plan/run/state.sqlite").is_file(),
            "refused closeout leaves the bundle intact"
        );
        assert_eq!(
            st.session("sess-d3").write_target,
            Some(bundle.clone()),
            "refused closeout leaves sessions byte-identical"
        );
        b.partition
            .ledger()
            .update(
                id,
                &brain_store::ItemUpdate {
                    status: Some("done".into()),
                    actor: "tester".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        st.delete_brain(&bundle).await.unwrap();
        assert!(!home.path().join("brains/plan/run/state.sqlite").is_file());

        // Plain: no gate at all.
        let plain = BrainName::parse("notes").unwrap();
        st.create_brain(&plain, "x").await.unwrap();
        let p = st.brain(&plain).await.unwrap();
        d3_add_item(&st, &p, "plain running", "in_progress");
        st.delete_brain(&plain).await.unwrap();
        assert!(!home.path().join("brains/notes/state.sqlite").is_file());
    }

    // (c) Unpublished bundle outbox refuses, drain passes; an
    // unacked delegation in the bundle log refuses, an acked chat
    // does not; an unresolved item_blocker refuses on its own.
    #[tokio::test]
    async fn d3_bundle_outbox_unacked_and_blocker_refuse() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        let b = st.brain(&bundle).await.unwrap();

        // Unpublished outbox row (ledger add carrying an emit, never drained).
        let emit = brain_store::OutboxEmit::new(
            d3_ulid("d3-outbox-1"),
            "team",
            brain_store::EventClass::Chat,
            "queued chat",
        );
        b.partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "emitter".into(),
                    emit: Some(emit),
                    ..Default::default()
                },
                "tester",
            )
            .unwrap();
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unpublished_outbox=1"), "{err}");
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");

        // Unacked delegation in the bundle's OWN log refuses; a
        // presented-acked chat in the same log does not count.
        let chat_id = d3_ulid("d3-chat-1");
        b.partition
            .bus()
            .append(&brain_store::NewEvent::new(
                chat_id.clone(),
                brain_store::EventClass::Chat,
                "acked chat",
            ))
            .unwrap();
        {
            let conn = rusqlite::Connection::open(home.path().join("brains/plan/run/state.sqlite"))
                .unwrap();
            conn.execute(
                "INSERT INTO bus_acks (event_id, agent_id, state, at) VALUES (?1, 'agent-1', 'presented', '2026-01-01T00:00:00Z')",
                rusqlite::params![chat_id],
            )
            .unwrap();
        }
        let deleg_id = d3_ulid("d3-deleg-1");
        b.partition
            .bus()
            .append(&brain_store::NewEvent::new(
                deleg_id.clone(),
                brain_store::EventClass::Delegation,
                "unacked delegation",
            ))
            .unwrap();
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unacked_blocking_events=1"), "{err}");
        {
            let conn = rusqlite::Connection::open(home.path().join("brains/plan/run/state.sqlite"))
                .unwrap();
            conn.execute(
                "INSERT INTO bus_acks (event_id, agent_id, state, at) VALUES (?1, 'agent-1', 'presented', '2026-01-01T00:00:00Z')",
                rusqlite::params![deleg_id],
            )
            .unwrap();
        }

        // Unresolved blocker on a (done) bundle item refuses alone.
        let done_id = d3_add_item(&st, &b, "finished but blocked", "done");
        b.partition
            .ledger()
            .add_blocker(done_id, &d3_ulid("d3-blocker-ev"))
            .unwrap();
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unresolved_blockers=1"), "{err}");
        b.partition
            .ledger()
            .resolve_blocker(done_id, &d3_ulid("d3-blocker-ev"))
            .unwrap();
        st.delete_brain(&bundle).await.unwrap();
    }

    // (9605 turn-3 F2) an already-open bundle that owes a knowledge
    // emission — a durable pending_emissions obligation whose
    // outbox insert never landed, so bus_outbox itself is empty —
    // must refuse closeout: deleting state.sqlite would destroy
    // the only evidence of the owed completion. Once the
    // obligation is resolved (heal enqueues and drains it), the
    // same bundle closes out normally.
    #[tokio::test]
    async fn d3_bundle_with_pending_emission_obligation_refuses_closeout() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        // Already open and cached: closeout reuses this handle
        // without any heal in between.
        let b = st.brain(&bundle).await.unwrap();
        let db = home.path().join("brains/plan/run/state.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO pending_emissions (version_id, entity_id, at) \
                 VALUES ('v-owed', 'e-owed', '2026-01-01T00:00:00+00:00')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            1,
            "the obligation counts as unpublished bundle-local work"
        );
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unpublished_outbox=1"), "{err}");
        assert!(
            db.is_file(),
            "refused closeout leaves the obligation's only evidence intact"
        );
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "DELETE FROM pending_emissions WHERE version_id = 'v-owed'",
                [],
            )
            .unwrap();
        }
        st.delete_brain(&bundle).await.unwrap();
        assert!(!db.is_file());
    }

    // (9605 turn-4 F1) a REAL tagged learn on an already-open
    // bundle whose pending_emissions INSERT faults: the learn
    // succeeds, bus_outbox stays empty and no obligation row
    // exists — only the version's pending_writes intent proves
    // the owed completion. Closeout must still refuse (deleting
    // state.sqlite would destroy that evidence before the next
    // heal); after heal recovers it and the publisher delivers
    // exactly one completion, the same bundle closes out.
    #[tokio::test]
    async fn d3_bundle_with_write_intent_only_completion_refuses_closeout() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        // Already open and cached: closeout reuses this handle
        // without any heal in between.
        let b = st.brain(&bundle).await.unwrap();
        let db = home.path().join("brains/plan/run/state.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER kill_obligation BEFORE INSERT ON pending_emissions \
                 BEGIN SELECT RAISE(ABORT, 'obligation fault'); END;",
            )
            .unwrap();
        }
        let dim = b.partition.manifest().unwrap().model_dim as usize;
        let now = Utc::now().to_rfc3339();
        let record = brain_store::RecordRow {
            entity_id: "eowed".into(),
            version_id: "vowed".into(),
            rev: 0,
            created_at: now.clone(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: "owed".into(),
            body: "owed body".into(),
            topics: vec!["test/topic".into()],
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        };
        let chunk = brain_store::ChunkRow {
            version_id: "vowed".into(),
            entity_id: "eowed".into(),
            chunk_index: 0,
            breadcrumb: String::new(),
            text: "chunk 0".into(),
            dense: Some(vec![0.1; dim]),
            colbert: Some(vec![0u8; 4]),
            colbert_tokens: 1,
            created_at: now,
            tier: "learned".into(),
            kind: "insight".into(),
            topics: vec!["test/topic".into()],
            tags: vec![],
            confidence: 0.8,
        };
        brain_store::publish(&b.partition, &b.knowledge, record, vec![chunk])
            .await
            .unwrap();
        // The learn landed; the ONLY durable evidence of its
        // completion is the surviving write intent.
        assert_eq!(b.partition.pending_writes().unwrap().len(), 1);
        assert!(b.partition.bus().drain_outbox(10).unwrap().is_empty());
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let obligations: i64 = conn
                .query_row("SELECT COUNT(*) FROM pending_emissions", [], |r| r.get(0))
                .unwrap();
            assert_eq!(obligations, 0, "no obligation row exists");
        }
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            1,
            "the intent-recoverable completion counts as unpublished bundle-local work"
        );
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unpublished_outbox=1"), "{err}");
        assert!(
            db.is_file(),
            "refused closeout leaves the intent's evidence intact"
        );

        // Recover: heal replays the intent against the
        // authoritative version metadata, the publisher delivers
        // exactly one completion, and only then may deletion run.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch("DROP TRIGGER kill_obligation;").unwrap();
        }
        brain_store::heal(&b.partition, &b.knowledge).await.unwrap();
        brain_store::heal(&b.partition, &b.knowledge).await.unwrap();
        let report = st.publish_outbox_once().await;
        assert_eq!(report.unpublished, 0, "{report:?}");
        let sid = brain_store::bus::source_event_id_for_version("vowed");
        let events = b.partition.bus().after(0, 100).unwrap();
        let delivered: Vec<_> = events
            .iter()
            .filter(|e| e.source_event_id.as_deref() == Some(sid.as_str()))
            .collect();
        assert_eq!(delivered.len(), 1, "exactly one delivery: {events:?}");
        assert_eq!(delivered[0].class, brain_store::EventClass::Completion);
        st.delete_brain(&bundle).await.unwrap();
        assert!(!db.is_file());
    }

    /// The exact crash window of knowledge.rs's heal test,
    /// built on an already-open bundle handle: intent + chunks
    /// (+ optionally the records row) landed, `finish_publish`
    /// never ran — no qualification stamp, no shadow row, no
    /// outbox row. Returns (home, state, bundle, handle, db).
    async fn d3_crashed_bundle(
        topics: Vec<String>,
        append_record: bool,
    ) -> (
        tempfile::TempDir,
        Arc<AppState>,
        BrainName,
        Arc<OpenBrain>,
        std::path::PathBuf,
    ) {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        let b = st.brain(&bundle).await.unwrap();
        let db = home.path().join("brains/plan/run/state.sqlite");
        let dim = b.partition.manifest().unwrap().model_dim as usize;
        let now = Utc::now().to_rfc3339();
        let mut record = brain_store::RecordRow {
            entity_id: "ecrash".into(),
            version_id: "vcrash".into(),
            rev: 0,
            created_at: now.clone(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: "crashed".into(),
            body: "crashed body".into(),
            topics: topics.clone(),
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        };
        record.rev = b.knowledge.max_rev("ecrash").await.unwrap() + 1;
        let chunk = brain_store::ChunkRow {
            version_id: "vcrash".into(),
            entity_id: "ecrash".into(),
            chunk_index: 0,
            breadcrumb: String::new(),
            text: "chunk 0".into(),
            dense: Some(vec![0.1; dim]),
            colbert: Some(vec![0u8; 4]),
            colbert_tokens: 1,
            created_at: now,
            tier: "learned".into(),
            kind: "insight".into(),
            topics,
            tags: vec![],
            confidence: 0.8,
        };
        b.partition.begin_pending("vcrash", "ecrash").unwrap();
        b.knowledge.append_chunks(&[chunk]).await.unwrap();
        if append_record {
            b.knowledge.append_record(&record).await.unwrap();
        }
        (home, st, bundle, b, db)
    }

    // (9605 turn-7 F1) a tagged publish that crashed after its
    // records append but before `finish_publish` stamped its
    // intent is invisible to the SQLite closeout probe (no
    // stamp, no shadow row) — yet heal against the
    // authoritative Lance records proves it owes exactly one
    // completion. Cached closeout must reconcile that intent
    // under the bundle writer lock BEFORE probing, so the
    // deletion refuses instead of discarding state.sqlite and
    // the Lance records with the completion unrecoverable.
    // Controls: the same crash shape with no records append
    // (true orphan) or no bus tag (untagged) owes nothing and
    // must still close out.
    #[tokio::test]
    async fn d3_cached_bundle_closeout_reconciles_unstamped_intents() {
        // Tagged + published: refuses until delivered once.
        let (_home, st, bundle, b, db) = d3_crashed_bundle(vec!["test/topic".into()], true).await;
        assert_eq!(b.partition.pending_writes().unwrap().len(), 1);
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            0,
            "the SQLite probe alone cannot see the unstamped intent"
        );
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("unpublished_outbox=1"), "{err}");
        assert!(db.is_file(), "refused closeout keeps state.sqlite");
        assert!(
            _home
                .path()
                .join("brains/plan/run/knowledge.lance")
                .is_dir(),
            "refused closeout keeps the Lance records"
        );
        // The reconciled completion delivers exactly once;
        // only then may deletion run.
        let report = st.publish_outbox_once().await;
        assert_eq!(report.unpublished, 0, "{report:?}");
        let sid = brain_store::bus::source_event_id_for_version("vcrash");
        let events = b.partition.bus().after(0, 100).unwrap();
        let delivered: Vec<_> = events
            .iter()
            .filter(|e| e.source_event_id.as_deref() == Some(sid.as_str()))
            .collect();
        assert_eq!(delivered.len(), 1, "exactly one delivery: {events:?}");
        assert_eq!(delivered[0].class, brain_store::EventClass::Completion);
        st.delete_brain(&bundle).await.unwrap();
        assert!(!db.is_file());

        // Orphan control: intent + chunks, never published.
        let (_home2, st2, bundle2, b2, db2) =
            d3_crashed_bundle(vec!["test/topic".into()], false).await;
        assert_eq!(b2.partition.pending_writes().unwrap().len(), 1);
        st2.delete_brain(&bundle2)
            .await
            .expect("a never-published orphan owes no completion");
        assert!(!db2.is_file());

        // Untagged control: published, but no topic is a bus tag.
        let (_home3, st3, bundle3, b3, db3) = d3_crashed_bundle(vec![], true).await;
        assert_eq!(b3.partition.pending_writes().unwrap().len(), 1);
        st3.delete_brain(&bundle3)
            .await
            .expect("an untagged publish owes no completion");
        assert!(!db3.is_file());
    }

    // (9605 turn-8 F1) the qualification write itself keeps
    // failing: a tagged v1 publishes while every UPDATE of
    // `pending_writes` aborts, so `finish_publish` stands the
    // publication and keeps the UNSTAMPED intent, exactly as
    // designed (ordinary publish success on emit errors). A
    // tombstone then supersedes v1, so the SQLite backlog probe
    // goes blind (unstamped + noncurrent counts nothing), and
    // closeout's reconciliation replays the same faulted UPDATE
    // and again returns success with the intent kept. Closeout
    // must verify that outcome and REFUSE: a completion is
    // deleted only once its qualification is durably
    // established, and a persistent write failure keeps it —
    // loud and recoverable — never deletes it. Once the fault
    // clears, heal lands the emit, exactly one delivery goes
    // out, and only then does deletion succeed.
    #[tokio::test]
    async fn d3_closeout_refuses_while_qualification_stamp_keeps_failing() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (_space, bundle) = d3_space_and_bundle(&st).await;
        let b = st.brain(&bundle).await.unwrap();
        let db = home.path().join("brains/plan/run/state.sqlite");
        let lance = home.path().join("brains/plan/run/knowledge.lance");
        let set_fault = |on: bool| {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(if on {
                "CREATE TRIGGER kill_stamp BEFORE UPDATE ON pending_writes \
                 BEGIN SELECT RAISE(ABORT, 'stamp fault'); END;"
            } else {
                "DROP TRIGGER kill_stamp;"
            })
            .unwrap();
        };
        let dim = b.partition.manifest().unwrap().model_dim as usize;
        let make = |version: &str, tombstone: bool| {
            let now = Utc::now().to_rfc3339();
            let record = brain_store::RecordRow {
                entity_id: "estamp".into(),
                version_id: version.into(),
                rev: 0,
                created_at: now.clone(),
                kind: "insight".into(),
                tier: "learned".into(),
                title: "stamped".into(),
                body: "stamped body".into(),
                topics: vec!["test/topic".into()],
                tags: vec![],
                confidence: 0.8,
                needs_evidence: false,
                evidence: "[]".into(),
                links: vec![],
                origin: "{}".into(),
                tombstone,
                reason: tombstone.then(|| "retire".to_string()),
                query: None,
            };
            let chunk = brain_store::ChunkRow {
                version_id: version.into(),
                entity_id: "estamp".into(),
                chunk_index: 0,
                breadcrumb: String::new(),
                text: "chunk 0".into(),
                dense: Some(vec![0.1; dim]),
                colbert: Some(vec![0u8; 4]),
                colbert_tokens: 1,
                created_at: now,
                tier: "learned".into(),
                kind: "insight".into(),
                topics: vec!["test/topic".into()],
                tags: vec![],
                confidence: 0.8,
            };
            (record, chunk)
        };

        set_fault(true);
        // Ordinary publish success on an emit error is preserved:
        // v1 lands in the authoritative records, the intent is
        // kept unstamped, nothing is queued.
        let (rec, chunk) = make("vstamp", false);
        brain_store::publish(&b.partition, &b.knowledge, rec, vec![chunk])
            .await
            .unwrap();
        assert_eq!(b.partition.pending_writes().unwrap().len(), 1);
        assert!(b.partition.bus().drain_outbox(10).unwrap().is_empty());
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let stamped: i64 = conn
                .query_row(
                    "SELECT bus_qualified FROM pending_writes WHERE version_id = 'vstamp'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(stamped, 0, "the qualification stamp never landed");
        }
        // Supersede v1 with a tombstone: the SQLite probe can no
        // longer prove the unstamped, noncurrent intent qualified.
        let (tomb, _) = make("vtomb", true);
        brain_store::publish(&b.partition, &b.knowledge, tomb, vec![])
            .await
            .unwrap();
        assert_eq!(b.partition.pending_writes().unwrap().len(), 1);
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            0,
            "the SQLite probe alone is blind to the superseded unstamped intent"
        );

        // The fault stays active through closeout's own
        // reconciliation: deletion must refuse whole.
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(err.contains("vstamp"), "{err}");
        assert!(db.is_file(), "refused closeout keeps state.sqlite");
        assert!(lance.is_dir(), "refused closeout keeps the Lance records");
        assert_eq!(
            b.partition.pending_writes().unwrap().len(),
            1,
            "the completion's recovery intent survives the refused closeout"
        );

        // Fault clears: heal stamps qualification and lands the
        // emit, exactly one delivery goes out, then deletion runs.
        set_fault(false);
        brain_store::heal(&b.partition, &b.knowledge).await.unwrap();
        brain_store::heal(&b.partition, &b.knowledge).await.unwrap();
        let report = st.publish_outbox_once().await;
        assert_eq!(report.unpublished, 0, "{report:?}");
        let sid = brain_store::bus::source_event_id_for_version("vstamp");
        let events = b.partition.bus().after(0, 100).unwrap();
        let delivered: Vec<_> = events
            .iter()
            .filter(|e| e.source_event_id.as_deref() == Some(sid.as_str()))
            .collect();
        assert_eq!(delivered.len(), 1, "exactly one delivery: {events:?}");
        assert_eq!(delivered[0].class, brain_store::EventClass::Completion);
        st.delete_brain(&bundle).await.unwrap();
        assert!(!db.is_file());
    }

    // Rewind one partition's state.sqlite to a genuine v9 shape
    // and fault the v9→v10 manifest stamp, so every partition
    // OPEN fails and rolls the upgrade back while the kind keys
    // and outbox rows stay readable read-only (64a6 F1).
    fn fault_v10_upgrade(db: &std::path::Path) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch(
            "ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
             UPDATE manifest SET value = '9' WHERE key = 'schema_version'; \
             PRAGMA user_version = 9; \
             CREATE TRIGGER kill_manifest_stamp BEFORE UPDATE ON manifest \
               WHEN NEW.key = 'schema_version' \
               BEGIN SELECT RAISE(ABORT, 'manifest stamp fault'); END; \
             CREATE TRIGGER kill_manifest_stamp_ins BEFORE INSERT ON manifest \
               WHEN NEW.key = 'schema_version' \
               BEGIN SELECT RAISE(ABORT, 'manifest stamp fault'); END;",
        )
        .unwrap();
    }

    // (64a6 turn-1 F1) a COLD bundle whose partition open fails
    // (the v9→v10 manifest write is faulted, so the upgrade
    // rolls back with the bundle kind and one unpublished
    // outbox row intact) must REFUSE deletion with every store
    // kept — the open failure can never bypass the closeout
    // gate and erase the unpublished completion. A proven-plain
    // partition under the same open failure still deletes
    // exactly as before: its kind is established read-only.
    #[tokio::test]
    async fn d3_failed_partition_open_never_bypasses_closeout() {
        let home = tempfile::tempdir().unwrap();
        let bundle_db = home.path().join("brains/plan/run/state.sqlite");
        let bundle_lance = home.path().join("brains/plan/run/knowledge.lance");
        let plain_db = home.path().join("brains/notes/state.sqlite");
        let bundle;
        let plain;
        {
            let st = open_state(home.path());
            let (_space, b) = d3_space_and_bundle(&st).await;
            bundle = b;
            // The plain brain is created FIRST: creating (fresh-
            // opening) any brain drains every open brain's outbox,
            // so the emit below must be the last write or its row
            // publishes before the partition ever goes cold.
            plain = BrainName::parse("notes").unwrap();
            st.create_brain(&plain, "x").await.unwrap();
            st.brain(&plain).await.unwrap();
            let bh = st.brain(&bundle).await.unwrap();
            bh.partition
                .ledger()
                .add(
                    &brain_store::NewItem {
                        item_type: "task".into(),
                        title: "emitter".into(),
                        emit: Some(brain_store::OutboxEmit::new(
                            d3_ulid("d3-cold-fault-1"),
                            "team",
                            brain_store::EventClass::Chat,
                            "queued chat",
                        )),
                        ..Default::default()
                    },
                    "tester",
                )
                .unwrap();
            assert_eq!(
                bh.partition.bus().outbox_backlog().unwrap().0,
                1,
                "setup: one unpublished completion goes cold with the bundle"
            );
            // Both partitions go cold: the whole AppState drops.
        }
        fault_v10_upgrade(&bundle_db);
        fault_v10_upgrade(&plain_db);

        let st = open_state(home.path());
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(
            err.contains("closeout") || err.contains("kind"),
            "a failed open refuses loudly, never bypasses: {err}"
        );
        assert!(bundle_db.is_file(), "state.sqlite survives the refusal");
        assert!(
            bundle_lance.is_dir(),
            "knowledge.lance survives the refusal"
        );
        {
            let conn = rusqlite::Connection::open_with_flags(
                &bundle_db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let unpublished: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM bus_outbox WHERE published_event_id IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(unpublished, 1, "the unpublished completion survives");
        }
        // Proven plain under the same fault: deletes as before.
        st.delete_brain(&plain).await.unwrap();
        assert!(
            !plain_db.is_file(),
            "a proven-plain partition still deletes"
        );
    }

    // (64a6 turn-2 F1) BOTH reads fail: the full open cannot
    // read the file and the read-only manifest lookup cannot
    // either (the SQLite header is unreadable for the whole
    // delete, across both classifications). Two failed reads
    // must never compose into deletion authorization — the
    // delete refuses as indeterminate, and once the header is
    // restored the bundle's unpublished completion is still
    // there. Before the fix, kind=None/identity=None passed
    // refusal() and same_partition() and reached the unlink.
    #[tokio::test]
    async fn d3_two_failed_reads_never_authorize_delete() {
        use std::io::{Read, Seek, SeekFrom, Write};
        let home = tempfile::tempdir().unwrap();
        let bundle_db = home.path().join("brains/plan/run/state.sqlite");
        let bundle;
        {
            let st = open_state(home.path());
            let (_space, b) = d3_space_and_bundle(&st).await;
            bundle = b;
            let bh = st.brain(&bundle).await.unwrap();
            bh.partition
                .ledger()
                .add(
                    &brain_store::NewItem {
                        item_type: "task".into(),
                        title: "emitter".into(),
                        emit: Some(brain_store::OutboxEmit::new(
                            d3_ulid("d3-two-failed-reads-1"),
                            "team",
                            brain_store::EventClass::Chat,
                            "queued chat",
                        )),
                        ..Default::default()
                    },
                    "tester",
                )
                .unwrap();
            assert_eq!(bh.partition.bus().outbox_backlog().unwrap().0, 1);
            // The bundle goes cold: the whole AppState drops.
        }
        // Make the main file self-contained, then make it
        // unreadable AS SQLITE for the duration of the delete.
        {
            let conn = rusqlite::Connection::open(&bundle_db).unwrap();
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
            conn.query_row("PRAGMA journal_mode = DELETE", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap();
        }
        let saved_header: Vec<u8> = {
            let mut f = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&bundle_db)
                .unwrap();
            let mut hdr = vec![0u8; 100];
            f.read_exact(&mut hdr).unwrap();
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(b"unreadable for this delete, not sqlite")
                .unwrap();
            hdr
        };

        let st = open_state(home.path());
        let err = st.delete_brain(&bundle).await.unwrap_err().to_string();
        assert!(
            err.contains("cannot be established"),
            "two failed reads refuse as indeterminate: {err}"
        );
        assert!(
            bundle_db.is_file(),
            "state.sqlite survives both failed reads"
        );
        // Restore the header: the unpublished completion survived.
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .open(&bundle_db)
                .unwrap();
            f.write_all(&saved_header).unwrap();
        }
        let conn = rusqlite::Connection::open_with_flags(
            &bundle_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let unpublished: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bus_outbox WHERE published_event_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unpublished, 1, "the unpublished completion survives");
    }

    // (64a6 turn-1 F2) a delete paused after classifying a PLAIN
    // partition must not unlink a REPLACEMENT created under the
    // same name while it paused: a second delete retires the
    // plain brain, a bundle is created in its place and acquires
    // an unpublished completion, and the resumed first delete
    // refuses as stale — the replacement and its outbox row
    // survive, because the kind decision is bound to the
    // partition identity re-verified at unlink time.
    #[tokio::test]
    async fn d3_stale_delete_never_unlinks_replacement_partition() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let space = BrainName::parse("team").unwrap();
        st.create_brain_with_kind(&space, "s", &PartitionKind::Space)
            .await
            .unwrap();
        // A brain name no parallel test uses: the pause map is
        // keyed by name process-wide, and any other test deleting
        // a same-named brain would consume this pause.
        let name = BrainName::parse("stale64a6/run").unwrap();
        st.create_brain(&name, "plain first").await.unwrap();

        let (paused_rx, resume_tx) = install_after_classify_pause("stale64a6/run");
        let st2 = st.clone();
        let name2 = name.clone();
        let first_delete = tokio::spawn(async move { st2.delete_brain(&name2).await });
        paused_rx
            .await
            .expect("first delete paused after classifying");

        // The interleaving: retire the plain brain, create a
        // BUNDLE under the same name, give it an unpublished
        // completion.
        st.delete_brain(&name).await.unwrap();
        st.create_brain_with_kind(&name, "bundle second", &PartitionKind::Bundle { space })
            .await
            .unwrap();
        let b = st.brain(&name).await.unwrap();
        b.partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "emitter".into(),
                    emit: Some(brain_store::OutboxEmit::new(
                        d3_ulid("d3-stale-1"),
                        "team",
                        brain_store::EventClass::Chat,
                        "queued chat",
                    )),
                    ..Default::default()
                },
                "tester",
            )
            .unwrap();
        assert_eq!(b.partition.bus().outbox_backlog().unwrap().0, 1);

        let _ = resume_tx.send(());
        let first = first_delete.await.unwrap();
        assert!(
            first.is_err(),
            "the stale delete must refuse, got {first:?}"
        );
        let db = home.path().join("brains/stale64a6/run/state.sqlite");
        assert!(db.is_file(), "the replacement partition survives");
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            1,
            "the replacement bundle's unpublished completion survives"
        );
    }

    // (64a6 turn-2 F2) the SAME-KIND replacement: the original
    // is a plain partition whose `bus_source_id` is stored as
    // a BLOB — the kind still reads plain and manifest
    // validation passes, but the identity cannot be decoded
    // as text, so the initial classification binds NO
    // identity. A delete paused there must never resume onto
    // a plain REPLACEMENT created under the same name: a
    // missing initial identity matches nothing.
    #[tokio::test]
    async fn d3_missing_identity_never_matches_same_kind_replacement() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        // A brain name no parallel test uses (pause map keying).
        let name = BrainName::parse("stale64a6t2/run").unwrap();
        st.create_brain(&name, "plain first").await.unwrap();
        let db = home.path().join("brains/stale64a6t2/run/state.sqlite");
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "UPDATE manifest SET value = CAST(value AS BLOB) \
                 WHERE key = 'bus_source_id'",
                [],
            )
            .unwrap();
            let ty: String = conn
                .query_row(
                    "SELECT typeof(value) FROM manifest WHERE key = 'bus_source_id'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(ty, "blob", "setup: the identity really is a BLOB");
        }

        let (paused_rx, resume_tx) = install_after_classify_pause("stale64a6t2/run");
        let st2 = st.clone();
        let name2 = name.clone();
        let first_delete = tokio::spawn(async move { st2.delete_brain(&name2).await });
        paused_rx
            .await
            .expect("first delete paused after classifying");

        // Retire the original (with its identity readable
        // again, so THIS delete is fully proven) and create a
        // plain replacement under the same name.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "UPDATE manifest SET value = CAST(value AS TEXT) \
                 WHERE key = 'bus_source_id'",
                [],
            )
            .unwrap();
        }
        st.delete_brain(&name).await.unwrap();
        st.create_brain(&name, "plain replacement").await.unwrap();

        let _ = resume_tx.send(());
        let first = first_delete.await.unwrap();
        assert!(
            first.is_err(),
            "a delete with no bound identity must refuse, got {first:?}"
        );
        assert!(db.is_file(), "the same-kind replacement survives");
    }

    // (d) A space refuses while a bundle names it; after that
    // bundle closes out, the space deletes normally.
    #[tokio::test]
    async fn d3_space_delete_refuses_while_bundle_names_it() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (space, bundle) = d3_space_and_bundle(&st).await;
        let err = st.delete_brain(&space).await.unwrap_err().to_string();
        assert!(err.contains("plan/run"), "{err}");
        assert!(home.path().join("brains/team/state.sqlite").is_file());
        st.delete_brain(&bundle).await.unwrap();
        st.delete_brain(&space).await.unwrap();
        assert!(!home.path().join("brains/team/state.sqlite").is_file());
    }

    // (item 64 F3) A dependent bundle whose partition open fails
    // (faulted migration) or whose manifest cannot be read at all
    // never reads as "no dependency": the space refuses to delete,
    // with every store intact. Both with a surviving catalog row
    // and for a copied-in bundle that has no row (catalog rebuilt).
    #[tokio::test]
    async fn d3_space_delete_refuses_when_dependent_bundle_unreadable() {
        let home = tempfile::tempdir().unwrap();
        let space_db = home.path().join("brains/team/state.sqlite");
        let bundle_db = home.path().join("brains/plan/run/state.sqlite");
        let space = BrainName::parse("team").unwrap();
        {
            let st = open_state(home.path());
            d3_space_and_bundle(&st).await;
        }
        // (1) failed open, manifest still readable read-only: the
        // bundle is PROVEN to name the space.
        fault_v10_upgrade(&bundle_db);
        {
            let st = open_state(home.path());
            let err = st.delete_brain(&space).await.unwrap_err();
            assert!(
                matches!(&err, StoreError::SpaceInUse { bundles, .. } if bundles == &["plan/run"]),
                "faulted-open bundle still names the space: {err}"
            );
            assert!(space_db.is_file(), "space survives");
        }
        // (2) the same bundle with NO catalog row (catalog derived,
        // rebuilt): the skipped directory is still a candidate.
        std::fs::remove_file(home.path().join("catalog.sqlite")).unwrap();
        {
            let st = open_state(home.path());
            let err = st.delete_brain(&space).await.unwrap_err();
            assert!(
                matches!(&err, StoreError::SpaceInUse { bundles, .. } if bundles == &["plan/run"]),
                "row-less faulted bundle still names the space: {err}"
            );
            assert!(space_db.is_file(), "space survives");
        }
        // (3) a manifest nothing can read: relationship
        // indeterminate, so the delete refuses (never "no bundle").
        std::fs::write(&bundle_db, b"this is not a database").unwrap();
        {
            let st = open_state(home.path());
            let err = st.delete_brain(&space).await.unwrap_err();
            assert!(
                matches!(&err, StoreError::CloseoutRefused { .. }),
                "unestablishable dependent refuses: {err}"
            );
            assert!(space_db.is_file(), "space survives");
        }
    }

    // (e) Exactly one space closeout completion, including after a
    // delete that fails AFTER the space append (registry persist)
    // and is retried; a second delete is ordinary brain-not-found.
    #[tokio::test]
    async fn d3_closeout_completion_is_exactly_once_across_retry() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (space, bundle) = d3_space_and_bundle(&st).await;
        st.update_session("sess-d3e", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::Exact(bundle.clone()),
                window: None,
            });
            s.write_target = Some(bundle.clone());
        })
        .unwrap();
        fail_state_writes(home.path(), true);
        assert!(st.delete_brain(&bundle).await.is_err());
        fail_state_writes(home.path(), false);
        let sp = st.brain(&space).await.unwrap();
        assert_eq!(
            d3_closeout_events(&sp).len(),
            1,
            "the failed attempt already recorded the closeout once"
        );
        st.delete_brain(&bundle).await.unwrap();
        let events = d3_closeout_events(&sp);
        assert_eq!(events.len(), 1, "retry must not double-record: {events:?}");
        assert!(
            events[0].body.contains("tester/testhost/plan/run"),
            "{}",
            events[0].body
        );
        let err = st.delete_brain(&bundle).await.unwrap_err();
        assert!(
            matches!(err, StoreError::BrainNotFound(_)),
            "second delete is ordinary not-found: {err:?}"
        );
    }

    // Item 63 (de0a F10): the closeout identity is the bundle's
    // durable INCARNATION, not its name + head seq. A bundle
    // deleted and recreated under the same name (both closed at
    // head 0) is two lifetimes: two completions, while a retry of
    // one lifetime (test (e) above) is still exactly one.
    #[tokio::test]
    async fn d3_closeout_completion_is_keyed_by_bundle_incarnation() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (space, bundle) = d3_space_and_bundle(&st).await;
        st.delete_brain(&bundle).await.unwrap();
        st.create_brain_with_kind(
            &bundle,
            "b again",
            &PartitionKind::Bundle {
                space: space.clone(),
            },
        )
        .await
        .unwrap();
        st.delete_brain(&bundle).await.unwrap();
        let sp = st.brain(&space).await.unwrap();
        let events = d3_closeout_events(&sp);
        assert_eq!(
            events.len(),
            2,
            "two bundle lifetimes under one name record two closeouts: {events:?}"
        );
    }

    // H2 (delete): a persist failure aborts delete BEFORE files go;
    // the retry then succeeds cleanly.
    #[tokio::test]
    async fn failed_delete_persist_aborts_and_retry_succeeds() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let doomed = BrainName::parse("doomed").unwrap();
        st.create_brain(&doomed, "x").await.unwrap();
        st.update_session("sess-a", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::Exact(doomed.clone()),
                window: None,
            });
            s.write_target = Some(doomed.clone());
        })
        .unwrap();
        fail_state_writes(home.path(), true);
        assert!(st.delete_brain(&doomed).await.is_err());
        assert!(
            home.path().join("brains/doomed/state.sqlite").is_file(),
            "files must survive a delete whose durable clear failed"
        );
        fail_state_writes(home.path(), false);
        assert_eq!(
            st.session("sess-a").write_target,
            Some(doomed.clone()),
            "failed delete must not publish the clear in memory"
        );
        st.delete_brain(&doomed).await.unwrap();
        assert_eq!(st.session("sess-a").write_target, None);
        assert!(!home.path().join("brains/doomed/state.sqlite").is_file());
    }

    // H3: an attach paused after opening its brain must refuse at
    // commit time once delete has completed, and reopen stays clean.
    #[tokio::test]
    async fn attach_commit_after_delete_refuses() {
        let home = tempfile::tempdir().unwrap();
        let victim = BrainName::parse("victim").unwrap();
        {
            let st = open_state(home.path());
            st.create_brain(&victim, "x").await.unwrap();
            let _opened = st.brain(&victim).await.unwrap(); // attach's open step
            st.delete_brain(&victim).await.unwrap(); // delete completes mid-attach
            let err = st
                .update_session_validated("sess-race", std::slice::from_ref(&victim), |s| {
                    s.attachments.push(Attachment {
                        spec: NameSpec::Exact(victim.clone()),
                        window: None,
                    });
                    s.write_target = Some(victim.clone());
                })
                .await;
            assert!(err.is_err(), "commit after delete must refuse: {err:?}");
            assert!(st.registry.restore("sess-race").unwrap().is_none());
        }
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-race").unwrap(),
            RestoreStatus::NeverSeen
        );
        assert!(st.session("sess-race").write_target.is_none());
    }

    /// Fault injection for ONE session's row only: a retained-row
    /// failure lands AFTER a live clear in a row-at-a-time delete.
    fn fail_state_writes_for(home: &std::path::Path, session: &str, on: bool) {
        let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
        if on {
            conn.execute_batch(&format!(
                "CREATE TRIGGER fail_one_ins BEFORE INSERT ON session_state \
                 WHEN NEW.session_id = '{session}' \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END; \
                 CREATE TRIGGER fail_one_upd BEFORE UPDATE ON session_state \
                 WHEN NEW.session_id = '{session}' \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END;"
            ))
            .unwrap();
        } else {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS fail_one_ins; DROP TRIGGER IF EXISTS fail_one_upd;",
            )
            .unwrap();
        }
    }

    // (1) Registered rebuild is atomic: if the scope upsert aborts,
    // the heartbeat + presence event must roll back with it — a
    // fresh heartbeat over the OLD scope would revive the expired
    // session's target on reopen.
    #[test]
    fn registered_expired_failed_rebuild_stays_expired() {
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        let agent = {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            let agent = reg
                .register(
                    &RegisterAgent {
                        session_id: "sess-reg".into(),
                        ..Default::default()
                    },
                    old,
                )
                .unwrap();
            reg.upsert_state(&StoredState {
                session_id: "sess-reg".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("plan/foo").unwrap()),
                subscriptions: vec![],
                cursor_blob: Some(vec![9]),
                updated_at: old,
            })
            .unwrap();
            agent
        };
        {
            let st = open_state(home.path());
            assert_eq!(
                st.restore_status("sess-reg").unwrap(),
                RestoreStatus::Expired
            );
            let events_before = st.registry.presence_events(&agent).unwrap().len();
            fail_state_writes(home.path(), true);
            let err = st.update_session("sess-reg", |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                });
                s.write_target = Some(BrainName::parse("toolbox").unwrap());
            });
            assert!(err.is_err(), "aborted scope write must refuse: {err:?}");
            fail_state_writes(home.path(), false);
            let restored = st.registry.restore("sess-reg").unwrap().unwrap();
            assert!(
                restored.agent.unwrap().last_heartbeat_at
                    < Utc::now() - chrono::Duration::hours(24),
                "heartbeat must roll back with the aborted scope"
            );
            assert_eq!(
                st.registry.presence_events(&agent).unwrap().len(),
                events_before,
                "presence event must roll back with the aborted scope"
            );
        }
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-reg").unwrap(),
            RestoreStatus::Expired,
            "failed rebuild must not revive the expired write target"
        );
        let s = st.session("sess-reg");
        assert!(s.attachments.is_empty() && s.write_target.is_none());
    }

    // (4) A session cached BEFORE `Registry::end` refuses an
    // ordinary scope commit afterwards; explicit re-registration
    // is the resume path.
    #[test]
    fn cached_ended_session_refuses_ordinary_attach_until_reregister() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let agent = st
            .registry
            .register(
                &RegisterAgent {
                    session_id: "sess-cached".into(),
                    ..Default::default()
                },
                Utc::now(),
            )
            .unwrap();
        st.update_session("sess-cached", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::parse("toolbox").unwrap(),
                window: None,
            });
            s.write_target = Some(BrainName::parse("toolbox").unwrap());
            s.cursor_blob = Some(vec![1]);
        })
        .unwrap();
        assert_eq!(
            st.restore_status("sess-cached").unwrap(),
            RestoreStatus::Live
        );
        st.registry.end(&agent, Utc::now()).unwrap();
        let err = st.update_session("sess-cached", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::parse("plan/foo").unwrap(),
                window: None,
            });
        });
        assert!(
            matches!(err, Err(StoreError::SessionEnded(_))),
            "cached ended id must refuse ordinary attach: {err:?}"
        );
        assert_eq!(
            st.restore_status("sess-cached").unwrap(),
            RestoreStatus::Expired
        );
        assert!(st.session("sess-cached").write_target.is_none());
        let row = st
            .registry
            .restore("sess-cached")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(row.attachments.len(), 1, "no zombie scope acknowledged");
        drop(st);
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-cached").unwrap(),
            RestoreStatus::Expired
        );
        st.registry
            .register(
                &RegisterAgent {
                    session_id: "sess-cached".into(),
                    ..Default::default()
                },
                Utc::now(),
            )
            .unwrap();
        let s = st
            .update_session("sess-cached", |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                });
                s.write_target = Some(BrainName::parse("toolbox").unwrap());
            })
            .unwrap();
        assert_eq!(s.attachments.len(), 1, "rebuild clears the old scope");
        assert_eq!(s.cursor_blob.as_deref(), Some(&[1u8][..]));
        assert_eq!(
            st.restore_status("sess-cached").unwrap(),
            RestoreStatus::Live
        );
    }

    // (2) A failed delete keeps the cached handle: an in-flight
    // holder and the next lookup must share ONE writer mutex.
    #[tokio::test]
    async fn failed_delete_retains_cached_handle_pointer() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let doomed = BrainName::parse("doomed").unwrap();
        st.create_brain(&doomed, "x").await.unwrap();
        let held = st.brain(&doomed).await.unwrap();
        st.update_session("sess-a", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::Exact(doomed.clone()),
                window: None,
            });
            s.write_target = Some(doomed.clone());
        })
        .unwrap();
        fail_state_writes(home.path(), true);
        assert!(st.delete_brain(&doomed).await.is_err());
        fail_state_writes(home.path(), false);
        let next = st.brain(&doomed).await.unwrap();
        assert!(
            Arc::ptr_eq(&held, &next),
            "failed delete must not split the partition's writer lock"
        );
        st.delete_brain(&doomed).await.unwrap();
        assert!(st.brain(&doomed).await.is_err());
    }

    /// Fault injection: catalog rescan aborts when it deletes the
    /// stale row — a LATE delete failure, after `state.sqlite` is gone.
    fn fail_catalog_delete(home: &std::path::Path, on: bool) {
        let conn = rusqlite::Connection::open(home.join("catalog.sqlite")).unwrap();
        if on {
            conn.execute_batch(
                "CREATE TRIGGER fail_cat_del BEFORE DELETE ON brains \
                 BEGIN SELECT RAISE(ABORT, 'injected catalog failure'); END;",
            )
            .unwrap();
        } else {
            conn.execute_batch("DROP TRIGGER IF EXISTS fail_cat_del;")
                .unwrap();
        }
    }

    // Turn-4 (2): once the authoritative `state.sqlite` is removed, a
    // later fallible step (catalog rescan) must not leave the removed
    // partition addressable through the cached handle.
    #[tokio::test]
    async fn late_delete_failure_after_unlink_evicts_cached_handle() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let doomed = BrainName::parse("doomed").unwrap();
        st.create_brain(&doomed, "x").await.unwrap();
        let _held = st.brain(&doomed).await.unwrap();
        fail_catalog_delete(home.path(), true);
        assert!(
            st.delete_brain(&doomed).await.is_err(),
            "injected catalog failure must surface"
        );
        fail_catalog_delete(home.path(), false);
        assert!(
            !home.path().join("brains/doomed/state.sqlite").is_file(),
            "authoritative file is gone before the late failure"
        );
        assert!(
            st.brain(&doomed).await.is_err(),
            "removed partition must not resolve through the cache"
        );
        assert!(!st.partition_exists(&doomed).await);
        // Exact attach revalidation refuses too.
        let err = st
            .update_session_validated("sess-late", std::slice::from_ref(&doomed), |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::Exact(doomed.clone()),
                    window: None,
                });
                s.write_target = Some(doomed.clone());
            })
            .await;
        assert!(
            err.is_err(),
            "exact attach after late-failed delete must refuse: {err:?}"
        );
        assert!(st.registry.restore("sess-late").unwrap().is_none());
    }

    // (3) Delete clears are all-or-nothing: a failure on a RETAINED
    // row must not leave a live session durably detached.
    #[tokio::test]
    async fn failed_delete_on_retained_row_leaves_live_and_retained_intact() {
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        let doomed = BrainName::parse("doomed").unwrap();
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-retained".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("doomed").unwrap(),
                    window: None,
                }],
                write_target: Some(doomed.clone()),
                subscriptions: vec![],
                cursor_blob: Some(vec![1, 2]),
                updated_at: old,
            },
        );
        let st = open_state(home.path());
        st.create_brain(&doomed, "x").await.unwrap();
        st.update_session("sess-live", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::Exact(doomed.clone()),
                window: None,
            });
            s.write_target = Some(doomed.clone());
        })
        .unwrap();
        fail_state_writes_for(home.path(), "sess-retained", true);
        assert!(st.delete_brain(&doomed).await.is_err());
        fail_state_writes_for(home.path(), "sess-retained", false);
        assert_eq!(
            st.session("sess-live").write_target,
            Some(doomed.clone()),
            "refused delete must not publish the live clear"
        );
        for id in ["sess-live", "sess-retained"] {
            let row = st.registry.restore(id).unwrap().unwrap().state.unwrap();
            assert_eq!(row.write_target, Some(doomed.clone()), "{id}");
            assert_eq!(row.attachments.len(), 1, "{id}");
        }
        assert!(home.path().join("brains/doomed/state.sqlite").is_file());
        st.delete_brain(&doomed).await.unwrap();
        assert_eq!(st.session("sess-live").write_target, None);
    }

    // b149 turn-4 F3 (item 25), re-expressed on the 675e
    // incarnation design: a forced unlink failure on the
    // checkpointed source itself must leave live AND retained
    // cursor blobs byte-identical — the log survives, so its
    // acknowledged positions survive with it. A later successful
    // delete ALSO leaves the blobs alone at this layer: the
    // sweep never rewrites checkpoints, and retirement takes
    // effect when brain-store spends the position against the
    // recreated log's new incarnation (proven behaviorally in
    // bus.rs `b149t4_failed_unlink_keeps_checkpoint_for_surviving_log`
    // and brain-store's `codex675e_bound_cursor_restarts_on_recreated_source`).
    #[tokio::test]
    async fn b149t4_failed_unlink_keeps_live_and_retained_cursors() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let old = Utc::now() - chrono::Duration::hours(25);
        let doomed = BrainName::parse("doomed").unwrap();
        let blob = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([
            (BrainName::parse("tester/testhost/doomed").unwrap(), 5),
            (BrainName::parse("tester/testhost/other").unwrap(), 2),
        ]))
        .unwrap()
        .encode();
        seed_state(
            home.path(),
            StoredState {
                session_id: "sess-retained".into(),
                attachments: vec![],
                write_target: None,
                subscriptions: vec![],
                cursor_blob: Some(blob.clone()),
                updated_at: old,
            },
        );
        let st = open_state(home.path());
        st.create_brain(&doomed, "x").await.unwrap();
        st.update_session("sess-live", |s| {
            s.cursor_blob = Some(blob.clone());
        })
        .unwrap();
        let dir = home.path().join("brains/doomed");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let deleted = st.delete_brain(&doomed).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(deleted.is_err(), "the forced unlink failure surfaces");
        assert!(dir.join("state.sqlite").is_file(), "the log survives");
        assert_eq!(
            st.session_snapshot("sess-live").cursor_blob.as_deref(),
            Some(blob.as_slice()),
            "live checkpoint byte-identical after failed unlink"
        );
        let retained = st
            .registry
            .restore("sess-retained")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(
            retained.cursor_blob.as_deref(),
            Some(blob.as_slice()),
            "retained checkpoint byte-identical after failed unlink"
        );
        // Successful retirement: the daemon still rewrites no
        // checkpoint bytes (675e) — retirement of a real (ack-
        // earned, incarnation-bound) position happens in
        // brain-store at spend time against the new log, while
        // the surviving source's position is untouched here.
        st.delete_brain(&doomed).await.unwrap();
        assert!(!dir.join("state.sqlite").is_file(), "the log is gone");
        for id in ["sess-live", "sess-retained"] {
            let row = st.registry.restore(id).unwrap().unwrap().state.unwrap();
            assert_eq!(
                row.cursor_blob.as_deref(),
                Some(blob.as_slice()),
                "{id}: checkpoint bytes ride the delete sweep verbatim"
            );
            let cur = brain_store::Cursor::decode(row.cursor_blob.as_deref().unwrap()).unwrap();
            assert_eq!(
                cur.position(&BrainName::parse("tester/testhost/other").unwrap()),
                2,
                "{id}: surviving source keeps its position"
            );
        }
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

    // R3 roster derivation: present = not-ended AND heartbeat age <
    // session TTL at the injected `now`; stale and ended agents stay
    // listed as not-present, legacy state-only sessions are absent,
    // and each entry joins the session's durable scope.
    #[test]
    fn roster_derives_presence_and_joins_scope() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_ttl(home.path(), 3600);
        let t0 = Utc::now();
        let reg = |id: &str| RegisterAgent {
            session_id: id.into(),
            harness: Some("muse".into()),
            ..Default::default()
        };
        st.registry.register(&reg("sess-live"), t0).unwrap();
        st.registry.register(&reg("sess-stale"), t0).unwrap();
        let ended = st.registry.register(&reg("sess-ended"), t0).unwrap();
        st.registry.end(&ended, t0).unwrap();
        st.update_session("sess-live", attach_alpha).unwrap();
        // Legacy: durable state, no agent row.
        st.update_session("sess-legacy", attach_alpha).unwrap();
        // Only the live one heartbeats forward.
        let live_id = st
            .registry
            .restore("sess-live")
            .unwrap()
            .unwrap()
            .agent
            .unwrap()
            .agent_id;
        let later = t0 + chrono::Duration::seconds(7200);
        st.registry.heartbeat(&live_id, later).unwrap();

        let roster = st.roster_at(later).unwrap();
        let by = |id: &str| roster.iter().find(|e| e.agent.session_id == id);
        assert_eq!(roster.len(), 3, "legacy session is not a roster agent");
        assert!(by("sess-legacy").is_none());
        let live = by("sess-live").unwrap();
        assert!(live.present);
        assert_eq!(live.attachments.len(), 3);
        assert_eq!(
            live.write_target,
            Some(BrainName::parse("plan/foo").unwrap())
        );
        assert_eq!(live.subscriptions, ["bus/"]);
        assert!(!by("sess-stale").unwrap().present, "heartbeat past TTL");
        assert!(!by("sess-ended").unwrap().present, "ended is never present");
    }

    // E2 (item 25): ack_cursor writes the blob through verbatim and
    // nothing else moves; a corrupt/foreign-version blob refuses with
    // the session untouched (loud rebuild, never a silent reset); the
    // acked blob survives prune-at-open + restart (test f).
    #[test]
    fn ack_cursor_is_verbatim_write_through_and_corrupt_blobs_refuse() {
        let home = tempfile::tempdir().unwrap();
        let blob: Vec<u8> = br#"{"v":1,"pos":{"tester/testhost/space":3}}"#.to_vec();
        {
            let st = open_state(home.path());
            st.update_session("sess-a", attach_alpha).unwrap();
            // CAS: attach_alpha left opaque bytes [9,8,7] stored; the
            // advance must name exactly the checkpoint it started from.
            let s = st
                .ack_cursor("sess-a", Some(&[9u8, 8, 7][..]), blob.clone())
                .unwrap();
            assert_eq!(s.cursor_blob.as_deref(), Some(blob.as_slice()));
            // Full-row write-through keeps the rest of the scope.
            assert_eq!(s.write_target, Some(BrainName::parse("plan/foo").unwrap()));
            assert_eq!(s.attachments.len(), 3);
            assert_eq!(s.subscriptions, ["bus/"]);
            // Committed BEFORE the return: the registry row has it.
            let row = st
                .registry
                .restore("sess-a")
                .unwrap()
                .unwrap()
                .state
                .unwrap();
            assert_eq!(row.cursor_blob.as_deref(), Some(blob.as_slice()));

            // Strict decode (review b149 F1): sequence form, duplicate
            // keys and non-canonical sources refuse like garbage does.
            for bad in [
                &b"garbage"[..],
                br#"{"v":99,"pos":{}}"#,
                br#"[1,{}]"#,
                br#"{"v":1,"pos":{"u/h/a":1,"u/h/a":99}}"#,
                br#"{"v":1,"pos":{"alpha":1}}"#,
            ] {
                let err = st
                    .ack_cursor("sess-a", Some(blob.as_slice()), bad.to_vec())
                    .unwrap_err();
                assert!(
                    matches!(err, StoreError::InvalidCursor(_)),
                    "corrupt blob must refuse loudly: {err}"
                );
            }
            // Untouched, in memory and in the registry — never reset.
            assert_eq!(
                st.session("sess-a").cursor_blob.as_deref(),
                Some(blob.as_slice())
            );
            let row = st
                .registry
                .restore("sess-a")
                .unwrap()
                .unwrap()
                .state
                .unwrap();
            assert_eq!(row.cursor_blob.as_deref(), Some(blob.as_slice()));
        }
        // Restart: prune runs at open, the live session rehydrates with
        // the acked blob byte-for-byte.
        let st = open_state(home.path());
        let s = st.session("sess-a");
        assert_eq!(s.cursor_blob.as_deref(), Some(blob.as_slice()));
        assert_eq!(st.restore_status("sess-a").unwrap(), RestoreStatus::Live);
    }

    // Review b149 F2: two advances computed from one checkpoint cannot
    // both land — the stale one refuses whole (opaque CAS under the
    // session lock) and succeeds only after recomputing from the
    // stored blob.
    #[test]
    fn ack_cursor_cas_refuses_stale_advance_until_recomputed() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.update_session("sess-a", |_| {}).unwrap();
        let blob_a: Vec<u8> = br#"{"v":1,"pos":{"tester/testhost/alpha":1}}"#.to_vec();
        let blob_b: Vec<u8> = br#"{"v":1,"pos":{"tester/testhost/beta":1}}"#.to_vec();
        st.ack_cursor("sess-a", None, blob_a.clone()).unwrap();
        // Disjoint advance from the SAME (empty) base: stale.
        let err = st.ack_cursor("sess-a", None, blob_b).unwrap_err();
        assert!(matches!(err, StoreError::StaleCursor(_)), "{err}");
        // Memory and registry still hold the first commit exactly.
        assert_eq!(
            st.session("sess-a").cursor_blob.as_deref(),
            Some(blob_a.as_slice())
        );
        let row = st
            .registry
            .restore("sess-a")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(row.cursor_blob.as_deref(), Some(blob_a.as_slice()));
        // Recompute from the current checkpoint through brain-store
        // (here: the union blob) and the retry lands with BOTH
        // sources — nothing was erased.
        let merged: Vec<u8> =
            br#"{"v":1,"pos":{"tester/testhost/alpha":1,"tester/testhost/beta":1}}"#.to_vec();
        let s = st
            .ack_cursor("sess-a", Some(blob_a.as_slice()), merged.clone())
            .unwrap();
        assert_eq!(s.cursor_blob.as_deref(), Some(merged.as_slice()));
        let decoded = brain_store::Cursor::decode(&merged).unwrap();
        assert_eq!(
            decoded.position(&BrainName::parse("tester/testhost/alpha").unwrap()),
            1
        );
        assert_eq!(
            decoded.position(&BrainName::parse("tester/testhost/beta").unwrap()),
            1
        );
    }

    // Review b149 F2: an expired-but-retained checkpoint is part of
    // the CAS — an advance computed from empty cannot overwrite it
    // through the rebuild seed on a cache miss.
    #[test]
    fn ack_cursor_cas_covers_the_expired_retained_checkpoint() {
        let home = tempfile::tempdir().unwrap();
        let retained: Vec<u8> = br#"{"v":1,"pos":{"tester/testhost/alpha":3}}"#.to_vec();
        {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            reg.upsert_state(&StoredState {
                session_id: "sess-old".into(),
                attachments: vec![],
                write_target: None,
                subscriptions: vec!["bus/".into()],
                cursor_blob: Some(retained.clone()),
                updated_at: Utc::now() - chrono::Duration::hours(25),
            })
            .unwrap();
        }
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-old").unwrap(),
            RestoreStatus::Expired
        );
        let fresh: Vec<u8> = br#"{"v":1,"pos":{"tester/testhost/beta":1}}"#.to_vec();
        let err = st.ack_cursor("sess-old", None, fresh).unwrap_err();
        assert!(matches!(err, StoreError::StaleCursor(_)), "{err}");
        let row = st
            .registry
            .restore("sess-old")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(
            row.cursor_blob.as_deref(),
            Some(retained.as_slice()),
            "the retained checkpoint survives the stale write"
        );
        // Naming the retained blob as the base lands the recomputed one.
        let merged: Vec<u8> =
            br#"{"v":1,"pos":{"tester/testhost/alpha":3,"tester/testhost/beta":1}}"#.to_vec();
        st.ack_cursor("sess-old", Some(retained.as_slice()), merged.clone())
            .unwrap();
        let row = st
            .registry
            .restore("sess-old")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        assert_eq!(row.cursor_blob.as_deref(), Some(merged.as_slice()));
    }

    // Turn-2 b149: a validated token persists ONLY onto its bound
    // session's checkpoint — B's evidence, from an equal (empty)
    // starting checkpoint, cannot advance A's cursor; the same
    // token lands on B's.
    #[test]
    fn ack_cursor_validated_binds_the_checkpoint_target() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.update_session("sess-a", |_| {}).unwrap();
        st.update_session("sess-b", |_| {}).unwrap();

        let ev = brain_store::SourcedEvent {
            source: BrainName::parse("tester/testhost/alpha").unwrap(),
            event: brain_store::Event {
                seq: 1,
                event_id: format!("01M8D00000000000000000{:04}", 1400),
                source_event_id: None,
                class: brain_store::EventClass::Chat,
                agent_id: None,
                recipient_agent_id: None,
                item_id: None,
                reply_to: None,
                body: "x".into(),
                tags: vec![],
                created_at: "2026-01-01T00:00:00Z".into(),
                archived_at: None,
            },
            incarnation: None,
        };
        let mut sent_b = brain_store::SentIds::new("sess-b", "agent-b");
        sent_b.mark_sent_events(std::slice::from_ref(&ev)).unwrap();
        let token = brain_store::Cursor::new()
            .validate_ack(&[ev], &sent_b)
            .unwrap();

        let err = st.ack_cursor_validated("sess-a", None, &token).unwrap_err();
        assert!(matches!(err, StoreError::AckRefused(_)), "{err}");
        assert!(
            st.session("sess-a").cursor_blob.is_none(),
            "A's checkpoint untouched by B's token"
        );

        let s = st.ack_cursor_validated("sess-b", None, &token).unwrap();
        assert_eq!(
            s.cursor_blob.as_deref(),
            Some(token.next_cursor().encode().as_slice())
        );
    }

    // Item 20/R4 retention composition: presence prune + daemon
    // restart must leave an expired session's recovery state
    // (cursor + subscriptions — the addressed inbox) recoverable,
    // with expired still distinguishable from never-seen; only past
    // the 90d tombstone window does the id become never-seen again
    // (the explicit-resync signal).
    #[test]
    fn prune_then_restart_keeps_expired_recoverable_vs_never_seen() {
        let home = tempfile::tempdir().unwrap();
        let ttl = Duration::from_secs(24 * 3600);
        let t0 = Utc::now() - chrono::Duration::hours(49);
        let agent_id;
        {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            agent_id = reg
                .register(
                    &RegisterAgent {
                        session_id: "sess-blocked".into(),
                        harness: Some("muse".into()),
                        ..Default::default()
                    },
                    t0,
                )
                .unwrap();
            reg.upsert_state(&StoredState {
                session_id: "sess-blocked".into(),
                attachments: vec![AttachmentState {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: None,
                }],
                write_target: Some(BrainName::parse("plan/foo").unwrap()),
                subscriptions: vec!["bus/blockers".into()],
                cursor_blob: Some(vec![4, 2]),
                updated_at: t0,
            })
            .unwrap();
            // Presence prune at t0+48h (past TTL): presence events go,
            // tombstone + cursor recovery stay.
            let report = reg.prune(t0 + chrono::Duration::hours(48), ttl).unwrap();
            assert!(report.presence_events_deleted >= 1, "{report:?}");
            assert_eq!(report.agents_deleted, 0, "{report:?}");
            assert_eq!(report.session_states_deleted, 0, "{report:?}");
        }
        // Daemon restart (open prunes + rehydrates): expired, loud,
        // scope NOT silently restored — but recovery state survives.
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-blocked").unwrap(),
            RestoreStatus::Expired
        );
        assert_eq!(
            st.restore_status("never-seen").unwrap(),
            RestoreStatus::NeverSeen
        );
        let fresh = st.update_session("never-seen", |_| {}).unwrap();
        assert!(fresh.cursor_blob.is_none() && fresh.subscriptions.is_empty());
        let rebuilt = st
            .update_session("sess-blocked", |s| {
                s.attachments.push(Attachment {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                });
            })
            .unwrap();
        assert_eq!(rebuilt.cursor_blob.as_deref(), Some(&[4u8, 2][..]));
        assert_eq!(rebuilt.subscriptions, ["bus/blockers"]);
        assert_eq!(rebuilt.attachments.len(), 1, "old scope cleared");
        assert_eq!(
            rebuilt.attachments[0].spec,
            NameSpec::parse("toolbox").unwrap(),
            "only the requested attachment is rebuilt"
        );
        assert_eq!(
            rebuilt.agent_id.as_deref(),
            Some(agent_id.as_str()),
            "the recovered recipient is the registered agent"
        );
        assert_eq!(
            rebuilt.write_target, None,
            "the expired write target is cleared, never silently restored"
        );
        drop(st);
        // Past the 90d window the tombstone prunes too: the same id
        // reads never-seen after restart (explicit resync, no cursor).
        {
            let reg = Registry::open(&home.path().join("registry.sqlite")).unwrap();
            // Well past the rebuild's own fresh activity + 90d.
            let report = reg.prune(t0 + chrono::Duration::days(200), ttl).unwrap();
            assert_eq!(report.agents_deleted, 1, "{report:?}");
            assert!(report.session_states_deleted >= 1, "{report:?}");
        }
        let st = open_state(home.path());
        assert_eq!(
            st.restore_status("sess-blocked").unwrap(),
            RestoreStatus::NeverSeen
        );
    }

    // ── E3 daemon publisher (item 26) ───────────────────────────────────

    fn plan_emit(src: &str, target: &str, item_id: i64) -> brain_store::OutboxEmit {
        let mut e = brain_store::OutboxEmit::new(
            src,
            target,
            brain_store::EventClass::Completion,
            format!("plan item {item_id} done"),
        );
        e.data = serde_json::json!({"transition": "status_done"});
        e
    }

    async fn seed_done_item(st: &Arc<AppState>, brain: &BrainName, src: &str, target: &str) {
        let b = st.brain(brain).await.unwrap();
        let item = b
            .partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "t".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        b.partition
            .ledger()
            .update(
                item.id,
                &brain_store::ItemUpdate {
                    status: Some("done".into()),
                    emit: Some(plan_emit(src, target, item.id)),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    const SRC1: &str = "01M8E3000000000000000000S1";
    const SRC2: &str = "01M8E3000000000000000000S2";

    // (E3-a) kill between tx-commit and publish: the outbox row is
    // durable with the mutation; a fresh AppState drains it to
    // exactly ONE completion event in the target space.
    #[tokio::test]
    async fn outbox_survives_restart_and_publishes_exactly_once() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        {
            let st = open_state(home.path());
            st.create_brain(&plan, "x").await.unwrap();
            st.create_brain(&BrainName::parse("space").unwrap(), "s")
                .await
                .unwrap();
            seed_done_item(&st, &plan, SRC1, "space").await;
            // Not yet drained: the "crash" is this drop.
            let b = st.brain(&plan).await.unwrap();
            assert_eq!(b.partition.bus().outbox_backlog().unwrap().0, 1);
        }
        let st = open_state(home.path());
        // Opening the source brain drains its outbox (the open seam);
        // an explicit drain afterwards must agree the work is done.
        let _src = st.brain(&plan).await.unwrap();
        let space = st.brain(&BrainName::parse("space").unwrap()).await.unwrap();
        let report = st.publish_outbox_once().await;
        assert_eq!(report.unpublished, 0, "{report:?}");
        assert!(report.failures.is_empty(), "{report:?}");
        let events = space.partition.bus().after(0, 10).unwrap();
        assert_eq!(events.len(), 1, "exactly one logical completion");
        assert_eq!(events[0].class, brain_store::EventClass::Completion);
        assert_eq!(events[0].source_event_id.as_deref(), Some(SRC1));
        assert_eq!(
            events[0].item_id, None,
            "item_id is source-partition local; cross-brain events carry refs, not ids"
        );
        let src = st.brain(&plan).await.unwrap();
        assert_eq!(src.partition.bus().outbox_backlog().unwrap().0, 0);
        // Draining again is a no-op.
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
        assert_eq!(space.partition.bus().count().unwrap(), 1);
    }

    // (E3-b) kill between Bus::append and mark_published: a trigger
    // aborts the outbox UPDATE after the target append committed.
    // The re-drain must still yield ONE event (source_event_id
    // dedupe) and then mark the row.
    #[tokio::test]
    async fn crash_between_append_and_mark_still_one_event() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        st.create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        seed_done_item(&st, &plan, SRC1, "space").await;

        let db = home.path().join("brains/plan/x/state.sqlite");
        {
            let raw = rusqlite::Connection::open(&db).unwrap();
            raw.execute_batch(
                "CREATE TRIGGER e3_kill_mark BEFORE UPDATE ON bus_outbox \
                 BEGIN SELECT RAISE(ABORT, 'killed before mark_published'); END;",
            )
            .unwrap();
        }
        let report = st.publish_outbox_once().await;
        assert_eq!(report.unpublished, 1, "row stays unpublished: {report:?}");
        assert!(!report.failures.is_empty(), "loud: {report:?}");
        let space = st.brain(&BrainName::parse("space").unwrap()).await.unwrap();
        assert_eq!(
            space.partition.bus().count().unwrap(),
            1,
            "the append itself committed before the kill"
        );

        {
            let raw = rusqlite::Connection::open(&db).unwrap();
            raw.execute_batch("DROP TRIGGER e3_kill_mark;").unwrap();
        }
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");
        assert_eq!(report.unpublished, 0, "{report:?}");
        assert_eq!(
            space.partition.bus().count().unwrap(),
            1,
            "re-drain dedupes on source_event_id: still ONE event"
        );
    }

    // (E3-e) a row whose target brain does not exist stays
    // unpublished and is reported loudly (count + oldest age), while
    // other rows still publish and ordinary dispatch keeps working
    // with unchanged result shape (G1).
    #[tokio::test]
    async fn missing_target_stays_unpublished_loudly_and_writes_still_work() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        st.create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        seed_done_item(&st, &plan, SRC1, "nope/missing").await;
        seed_done_item(&st, &plan, SRC2, "space").await;

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");
        assert_eq!(report.unpublished, 1, "{report:?}");
        assert!(report.oldest_unpublished_at.is_some(), "{report:?}");
        assert!(report.oldest_unpublished_age_secs.is_some(), "{report:?}");
        assert!(
            report.failures.iter().any(|f| f.contains("nope/missing")),
            "failure names the missing target: {report:?}"
        );
        let src = st.brain(&plan).await.unwrap();
        let rows = src.partition.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source_event_id, SRC1, "never dropped");

        // State writes are never blocked by the backlog, and the
        // plan result keeps its exact pre-E3 shape.
        let v = crate::tools::dispatch(
            &st,
            "sess-e3",
            "plan",
            serde_json::json!({"brain": "plan/x", "op": "add", "item_type": "task", "title": "still works"}),
        )
        .await
        .unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "created_at",
                "data",
                "description",
                "id",
                "item_type",
                "priority",
                "projection",
                "status",
                "title",
                "updated_at"
            ],
            "G1: plan add result bytes unchanged by E3"
        );
    }

    // (E3 dispatch path) plan transitions through the verb emit and
    // publish without any explicit drain call: done and blocked
    // emit, an ordinary task add and an in_progress move do not.
    #[tokio::test]
    async fn plan_dispatch_emits_only_the_closed_list() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("plan/x").unwrap(), "x")
            .await
            .unwrap();
        let call = |args: serde_json::Value| {
            let st = st.clone();
            async move {
                crate::tools::dispatch(&st, "sess-e3", "plan", args)
                    .await
                    .unwrap()
            }
        };
        let task = call(serde_json::json!({
            "brain": "plan/x", "op": "add", "item_type": "task", "title": "plain"
        }))
        .await;
        let delegation = call(serde_json::json!({
            "brain": "plan/x", "op": "add", "item_type": "delegation", "title": "hand off"
        }))
        .await;
        call(serde_json::json!({
            "brain": "plan/x", "op": "update", "id": task["id"], "status": "in_progress"
        }))
        .await;
        call(serde_json::json!({
            "brain": "plan/x", "op": "update", "id": task["id"], "status": "blocked"
        }))
        .await;
        call(serde_json::json!({
            "brain": "plan/x", "op": "update", "id": delegation["id"], "status": "done"
        }))
        .await;

        let b = st
            .brain(&BrainName::parse("plan/x").unwrap())
            .await
            .unwrap();
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            0,
            "dispatch drained the outbox"
        );
        let events = b.partition.bus().after(0, 20).unwrap();
        let bodies: Vec<&str> = events.iter().map(|e| e.body.as_str()).collect();
        assert_eq!(
            events.len(),
            3,
            "delegation add + blocked + done only: {bodies:?}"
        );
        assert!(events
            .iter()
            .all(|e| e.class == brain_store::EventClass::Completion));
        assert!(
            bodies.iter().any(|b| b.contains("delegation")),
            "{bodies:?}"
        );
        assert!(bodies.iter().any(|b| b.contains("blocked")), "{bodies:?}");
        assert!(bodies.iter().any(|b| b.contains("done")), "{bodies:?}");
        // Same-brain target: the event's item_id joins the ledger row.
        assert!(events.iter().all(|e| e.item_id.is_some()), "{events:?}");
    }

    // (E3 dispatch path) knowledge writes through the verbs: a
    // tagged learn and its relearn each emit one completion into the
    // brain's own log; an untagged learn emits nothing. The verbs'
    // results are untouched (asserted by the G1 suites).
    #[tokio::test]
    async fn learn_dispatch_emits_only_when_tagged() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        crate::tools::dispatch(
            &st,
            "sess-e3",
            "attach",
            serde_json::json!({"brains": ["kb"], "create": true, "write": "kb"}),
        )
        .await
        .unwrap();
        let learned = crate::tools::dispatch(
            &st,
            "sess-e3",
            "learn",
            serde_json::json!({
                "title": "tagged fact", "body": "a tagged body", "kind": "fact",
                "topics": ["rust/async"],
                "evidence": [{"type": "command", "ref": "true"}]
            }),
        )
        .await
        .unwrap();
        crate::tools::dispatch(
            &st,
            "sess-e3",
            "learn",
            serde_json::json!({
                "title": "untagged fact", "body": "an untagged body", "kind": "fact",
                "evidence": [{"type": "command", "ref": "true"}]
            }),
        )
        .await
        .unwrap();
        crate::tools::dispatch(
            &st,
            "sess-e3",
            "relearn",
            serde_json::json!({
                "ref": learned["ref"],
                "changes": {"body": "a revised tagged body"},
                "reason": "correction"
            }),
        )
        .await
        .unwrap();

        let b = st.brain(&BrainName::parse("kb").unwrap()).await.unwrap();
        assert_eq!(b.partition.bus().outbox_backlog().unwrap().0, 0);
        let events = b.partition.bus().after(0, 20).unwrap();
        assert_eq!(events.len(), 2, "tagged learn + its relearn: {events:?}");
        assert!(events
            .iter()
            .all(|e| e.class == brain_store::EventClass::Completion
                && e.tags == ["rust/async"]
                && e.body.contains("published")));
        // Stable identity: event_id IS ULID(version_id).
        assert_eq!(
            events[0].event_id,
            learned["version_id"].as_str().unwrap(),
            "the daemon mints ULID version ids, so ULID(version_id) is the version id"
        );
    }

    fn seed_outbox_row(b: &OpenBrain, src: u128, target: &str, actor: &str) {
        let mut e = brain_store::OutboxEmit::new(
            ulid::Ulid::from(src).to_string(),
            target,
            brain_store::EventClass::Completion,
            format!("seeded row {src}"),
        );
        e.data = serde_json::json!({"transition": "status_done"});
        let item = b
            .partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "delegation".into(),
                    title: format!("row {src}"),
                    emit: Some(e),
                    ..Default::default()
                },
                actor,
            )
            .unwrap();
        let _ = item;
    }

    // (E3 review F2) a full 512-row page of failures cannot starve
    // the healthy row behind it: one sweep pages past every failure,
    // publishes the healthy row, and reports the rest exactly.
    #[tokio::test]
    async fn healthy_row_behind_a_full_failed_page_publishes() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        st.create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        let b = st.brain(&plan).await.unwrap();
        for i in 1..=512u128 {
            seed_outbox_row(&b, i, "nope/missing", "test");
        }
        seed_outbox_row(&b, 513, "space", "test");

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");
        assert_eq!(report.unpublished, 512, "{report:?}");
        assert_eq!((report.failed, report.skipped), (1, 511), "{report:?}");
        assert!(report.oldest_unpublished_at.is_some(), "{report:?}");
        assert!(report.oldest_unpublished_age_secs.is_some(), "{report:?}");
        let space = st.brain(&BrainName::parse("space").unwrap()).await.unwrap();
        assert_eq!(space.partition.bus().count().unwrap(), 1);
        // The next sweep revisits the failures (still counted, the
        // healthy row never re-publishes).
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
        assert_eq!(report.unpublished, 512, "{report:?}");
        assert_eq!(space.partition.bus().count().unwrap(), 1);
    }

    /// `open_state` under other `[bus]` caps.
    fn open_state_capped(
        home: &std::path::Path,
        set: impl FnOnce(&mut crate::config::BusConfig),
    ) -> Arc<AppState> {
        let embedder = Arc::new(HashEmbedder::new(64));
        let mut config = Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        set(&mut config.bus);
        AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
    }

    /// A `plan/x` source and a `space` target.
    async fn outbox_pair(st: &AppState) -> (Arc<OpenBrain>, Arc<OpenBrain>) {
        let plan = BrainName::parse("plan/x").unwrap();
        let space = BrainName::parse("space").unwrap();
        st.create_brain(&plan, "x").await.unwrap();
        st.create_brain(&space, "s").await.unwrap();
        (
            st.brain(&plan).await.unwrap(),
            st.brain(&space).await.unwrap(),
        )
    }

    // A rate refusal is the target's state, not the row's: the sweep
    // attempts no later row for that target.
    #[tokio::test]
    async fn a_rate_limited_target_ends_its_attempts_for_the_sweep() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_capped(home.path(), |bus| bus.burst = 2);
        let (plan, space) = outbox_pair(&st).await;
        for i in 1..=6 {
            seed_outbox_row(&plan, i, "space", "test");
        }

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 2, "{report:?}");
        assert_eq!((report.failed, report.skipped), (1, 3), "{report:?}");
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
        assert_eq!(report.unpublished, 4, "{report:?}");
        assert_eq!((report.failed, report.skipped), (1, 3), "{report:?}");
        assert_eq!(report.failures.len(), 1, "one refused attempt: {report:?}");
        assert_eq!(space.partition.bus().count().unwrap(), 2);
    }

    // One sweep makes a bounded number of attempts, and the next one
    // carries on where it stopped.
    #[tokio::test]
    async fn a_sweep_is_bounded_and_the_next_one_finishes() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_capped(home.path(), |bus| {
            bus.burst = 1_000_000;
            bus.rate_per_min = 1_000_000;
        });
        let (plan, _) = outbox_pair(&st).await;
        for i in 1..=(OUTBOX_SWEEP_ATTEMPTS as u128 + 10) {
            seed_outbox_row(&plan, i, "space", "test");
        }

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, OUTBOX_SWEEP_ATTEMPTS, "{report:?}");
        assert_eq!(report.unpublished, 10, "{report:?}");
        assert!(report.deferred, "{report:?}");
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 10, "{report:?}");
        assert_eq!(report.unpublished, 0, "{report:?}");
        assert!(!report.deferred, "{report:?}");
    }

    // Rows that can never publish use up one sweep's attempts, not
    // every sweep's: the row behind them still gets its turn, and the
    // report stays small however many failed.
    #[tokio::test]
    async fn failing_rows_cannot_starve_the_rows_behind_them() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let (plan, space) = outbox_pair(&st).await;
        for i in 1..=(OUTBOX_SWEEP_ATTEMPTS as u128) {
            seed_outbox_row(&plan, i, "space", "test");
        }
        rusqlite::Connection::open(
            home.path()
                .join("brains/plan/x")
                .join(brain_store::partition::STATE_DB),
        )
        .unwrap()
        .execute("UPDATE bus_outbox SET payload_json = 'torn'", [])
        .unwrap();
        seed_outbox_row(&plan, OUTBOX_SWEEP_ATTEMPTS as u128 + 1, "space", "test");

        let first = st.publish_outbox_once().await;
        assert_eq!(first.failed, OUTBOX_SWEEP_ATTEMPTS, "{first:?}");
        assert_eq!(first.failures.len(), OUTBOX_FAILURE_SAMPLES, "{first:?}");
        let second = st.publish_outbox_once().await;
        assert_eq!(first.published + second.published, 1, "{second:?}");
        assert_eq!(second.unpublished, 512, "{second:?}");
        assert_eq!(space.partition.bus().count().unwrap(), 1);
    }

    // The cap the publisher appends under may be lower than the one a
    // row was queued under: the footer sheds to fit it, and the
    // references outlast the descriptive fields.
    #[tokio::test]
    async fn a_lowered_body_cap_sheds_footer_data_to_fit() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_capped(home.path(), |bus| bus.max_body_bytes = 160);
        let (plan, space) = outbox_pair(&st).await;
        seed_outbox_row(&plan, 1, "space", &"a".repeat(600));

        let report = st.publish_outbox_once().await;
        assert_eq!((report.published, report.unpublished), (1, 0), "{report:?}");
        let body = &space.partition.bus().after(0, 1).unwrap()[0].body;
        assert!(body.len() <= 160, "{} bytes", body.len());
        assert!(body.starts_with("seeded row 1"), "{body}");
        let data = brain_store::parse_outbox_data(body).expect("a footer still fits");
        assert_eq!(data["item_ref"], "plan/x:items:1");
    }

    // A queued body that alone exceeds the lowered cap is cut on a
    // character boundary rather than left undeliverable.
    #[tokio::test]
    async fn a_lowered_body_cap_cuts_an_oversized_queued_body() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state_capped(home.path(), |bus| bus.max_body_bytes = 64);
        let (plan, space) = outbox_pair(&st).await;
        let emit = brain_store::OutboxEmit::new(
            ulid::Ulid::from(1u128).to_string(),
            "space",
            brain_store::EventClass::Completion,
            "é".repeat(100),
        );
        plan.partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "long body".into(),
                    emit: Some(emit),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();

        let report = st.publish_outbox_once().await;
        assert_eq!((report.published, report.unpublished), (1, 0), "{report:?}");
        let body = &space.partition.bus().after(0, 1).unwrap()[0].body;
        assert_eq!(body, &format!("{}...", "é".repeat(30)));
    }

    // (E3 review F3) the published cross-brain event itself carries
    // the source reference and the request-time actor: read back
    // from the TARGET after publish (and still after a re-drain).
    #[tokio::test]
    async fn cross_brain_event_preserves_source_ref_and_actor() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        st.create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        let b = st.brain(&plan).await.unwrap();
        seed_outbox_row(&b, 42, "space", "the-writer");

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");
        let space = st.brain(&BrainName::parse("space").unwrap()).await.unwrap();
        let events = space.partition.bus().after(0, 10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].item_id, None, "foreign key stays source-local");
        let data = brain_store::parse_outbox_data(&events[0].body)
            .expect("target event carries the outbox data footer");
        assert_eq!(data["item_ref"], "plan/x:items:1");
        assert_eq!(data["item_id"], 1);
        assert_eq!(data["actor"], "the-writer");
        assert_eq!(data["title"], "row 42");
        // Re-drain: still one event, still carrying the provenance.
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
        assert_eq!(space.partition.bus().count().unwrap(), 1);
    }

    // (E3 review F5) a canonical target under THIS host's origin
    // resolves to the local partition (and joins its ledger); a
    // foreign-origin spelling keeps its literal meaning and, with
    // no such partition, stays unpublished.
    #[tokio::test]
    async fn canonical_targets_localize_against_the_daemon_origin() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        let b = st.brain(&plan).await.unwrap();
        // Own-origin canonical spelling of the source brain itself.
        seed_outbox_row(&b, 7, "tester/testhost/plan/x", "test");
        seed_outbox_row(&b, 8, "other/host2/space", "test");

        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 1, "{report:?}");
        assert_eq!(report.unpublished, 1, "{report:?}");
        let events = b.partition.bus().after(0, 10).unwrap();
        assert_eq!(events.len(), 1, "published into the local partition");
        assert_eq!(
            events[0].item_id,
            Some(1),
            "same partition after localization: item_id joins"
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.contains("other/host2/space")),
            "foreign origin keeps its meaning: {report:?}"
        );
    }

    // (E3 review F6) cold targets form a chain (a -> b -> c): one
    // sweep opens them iteratively — no nested drain re-publishes a
    // row — and two concurrent sweeps over one row publish it once
    // between them (only the mark transition counts).
    #[tokio::test]
    async fn cold_target_chain_and_concurrent_drains_count_once() {
        let home = tempfile::tempdir().unwrap();
        let a = BrainName::parse("chain/a").unwrap();
        let bname = BrainName::parse("chain/b").unwrap();
        let c = BrainName::parse("chain/c").unwrap();
        {
            let st = open_state(home.path());
            st.create_brain(&a, "a").await.unwrap();
            st.create_brain(&bname, "b").await.unwrap();
            st.create_brain(&c, "c").await.unwrap();
            let ba = st.brain(&a).await.unwrap();
            seed_outbox_row(&ba, 11, "chain/b", "test");
            let bb = st.brain(&bname).await.unwrap();
            seed_outbox_row(&bb, 12, "chain/c", "test");
            // Drop = daemon restart: b and c go cold with rows queued.
        }
        let st = open_state(home.path());
        let ba = st.brain(&a).await.unwrap();
        // The open-time drain walked a -> b -> c iteratively.
        let bc = st.brain(&c).await.unwrap();
        assert_eq!(
            bc.partition.bus().count().unwrap(),
            1,
            "the cold chain delivered end to end"
        );
        let bb = st.brain(&bname).await.unwrap();
        assert_eq!(bb.partition.bus().count().unwrap(), 1);

        // Two concurrent sweeps, one fresh row: exactly one of them
        // reports the publication, and the target holds one event.
        seed_outbox_row(&ba, 13, "chain/b", "test");
        let (r1, r2) = tokio::join!(st.publish_outbox_once(), st.publish_outbox_once());
        assert_eq!(
            r1.published + r2.published,
            1,
            "concurrent sweeps share one mark transition: {r1:?} {r2:?}"
        );
        assert_eq!(bb.partition.bus().count().unwrap(), 2);
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
    }

    // (E3 review F4) through the daemon: a brain whose name carries
    // a literal `brains` segment gets its catalog identity stamped
    // at open, so a tagged learn emits and drains like any other.
    #[tokio::test]
    async fn literal_brains_segment_brain_emits_through_the_daemon() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        crate::tools::dispatch(
            &st,
            "sess-e3",
            "attach",
            serde_json::json!({"brains": ["team/brains/space"], "create": true, "write": "team/brains/space"}),
        )
        .await
        .unwrap();
        crate::tools::dispatch(
            &st,
            "sess-e3",
            "learn",
            serde_json::json!({
                "title": "nested tagged fact", "body": "body", "kind": "fact",
                "topics": ["rust/async"],
                "evidence": [{"type": "command", "ref": "true"}]
            }),
        )
        .await
        .unwrap();
        let b = st
            .brain(&BrainName::parse("team/brains/space").unwrap())
            .await
            .unwrap();
        assert_eq!(b.partition.bus().outbox_backlog().unwrap().0, 0);
        let events = b.partition.bus().after(0, 10).unwrap();
        assert_eq!(events.len(), 1, "tagged learn published: {events:?}");
        let data = brain_store::parse_outbox_data(&events[0].body).unwrap();
        assert!(
            data["record_ref"]
                .as_str()
                .unwrap()
                .starts_with("team/brains/space:"),
            "{data}"
        );
    }

    // (E4) at bus capacity the publisher refuses the NEW BUS traffic
    // only: the ledger write that emitted the event stands, its outbox
    // row stays unpublished and counted, and the same pass sweeps aged
    // events into the archive (identity intact).
    #[tokio::test]
    async fn e4_capacity_refusal_leaves_state_write_and_outbox_intact() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        let space = st
            .create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        // Fill the target's burst window (300 at one instant, seeded
        // under generous caps so the seeding itself is not the cap).
        let generous = brain_store::bus::BusCaps {
            burst: 1_000_000,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let now = Utc::now();
        for i in 0..300u128 {
            space
                .partition
                .bus()
                .append_with_caps(
                    &brain_store::NewEvent::new(
                        ulid::Ulid::from(i + 1).to_string(),
                        brain_store::EventClass::Chat,
                        "m",
                    ),
                    &generous,
                    now,
                )
                .unwrap();
        }
        let aged_id = "01M8D0000000000000000000E4";
        let mut aged =
            brain_store::NewEvent::new(aged_id, brain_store::EventClass::Chat, "old chat");
        aged.created_at = Some((now - chrono::Duration::days(91)).to_rfc3339());
        space.partition.bus().append(&aged).unwrap();

        // The state write + its emission land first and must stand.
        seed_done_item(&st, &plan, SRC1, "space").await;
        let report = st.publish_outbox_once().await;
        assert_eq!(report.published, 0, "{report:?}");
        assert_eq!(
            report.unpublished, 1,
            "the refused row is counted, not dropped: {report:?}"
        );
        assert!(
            report
                .failures
                .iter()
                .any(|f| f.contains("bus rate limited")),
            "{report:?}"
        );
        assert_eq!(
            report.archived, 1,
            "the aged event swept in the same pass: {report:?}"
        );
        let src = st.brain(&plan).await.unwrap();
        assert_eq!(
            src.partition.ledger().get(1).unwrap().item.status,
            "done",
            "the plan write was never endangered by the bus refusal"
        );
        assert_eq!(src.partition.bus().outbox_backlog().unwrap().0, 1);
        let archived = space.partition.bus().get(aged_id).unwrap().unwrap();
        assert!(
            archived.archived_at.is_some(),
            "followable from the archive"
        );
        assert_eq!(space.partition.bus().count().unwrap(), 300);
    }

    // (9605 turn-2, rate clock) re-drain admission is charged to
    // the DELIVERY window, never the row's frozen source time: a
    // row emitted inside a burst that has long expired publishes
    // on the next drain — keeping its source_event_id and its
    // source timestamp on the delivered event.
    #[tokio::test]
    async fn rate_limited_row_publishes_once_its_burst_window_expires() {
        let home = tempfile::tempdir().unwrap();
        let plan = BrainName::parse("plan/x").unwrap();
        let st = open_state(home.path());
        st.create_brain(&plan, "x").await.unwrap();
        let space = st
            .create_brain(&BrainName::parse("space").unwrap(), "s")
            .await
            .unwrap();
        // A 300-event burst two hours ago fills THAT window.
        let generous = brain_store::bus::BusCaps {
            burst: 1_000_000,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let burst_at = Utc::now() - chrono::Duration::hours(2);
        for i in 0..300u128 {
            space
                .partition
                .bus()
                .append_with_caps(
                    &brain_store::NewEvent::new(
                        ulid::Ulid::from(i + 1).to_string(),
                        brain_store::EventClass::Chat,
                        "m",
                    ),
                    &generous,
                    burst_at,
                )
                .unwrap();
        }
        // The outbox row was emitted inside that same burst (and
        // refused then): backdate it to the burst instant.
        seed_done_item(&st, &plan, SRC1, "space").await;
        {
            let db = home.path().join("brains/plan/x/state.sqlite");
            let raw = rusqlite::Connection::open(&db).unwrap();
            raw.execute(
                "UPDATE bus_outbox SET created_at = ?1",
                [burst_at.to_rfc3339()],
            )
            .unwrap();
        }
        let report = st.publish_outbox_once().await;
        assert_eq!(
            report.published, 1,
            "the expired burst no longer refuses delivery: {report:?}"
        );
        assert_eq!(report.unpublished, 0, "{report:?}");
        let events = space.partition.bus().after(0, 400).unwrap();
        let delivered = events
            .iter()
            .find(|e| e.source_event_id.as_deref() == Some(SRC1))
            .expect("the row delivered into the target");
        assert_eq!(
            delivered.created_at,
            burst_at.to_rfc3339(),
            "the delivered event keeps its source timestamp"
        );
    }

    // (9605 turn-2, cold target) a failing A->B append must not
    // skip B's own recovery: B was opened by the attempt, so the
    // SAME sweep still drains B's healthy B->C row. Counts are
    // read through raw SQLite after the one sweep (opening C via
    // the daemon would run a second sweep and mask the result).
    #[tokio::test]
    async fn failed_append_to_cold_target_still_drains_that_target() {
        let home = tempfile::tempdir().unwrap();
        let a = BrainName::parse("chain/a").unwrap();
        let bname = BrainName::parse("chain/b").unwrap();
        let c = BrainName::parse("chain/c").unwrap();
        {
            let st = open_state(home.path());
            st.create_brain(&a, "a").await.unwrap();
            st.create_brain(&bname, "b").await.unwrap();
            st.create_brain(&c, "c").await.unwrap();
            let ba = st.brain(&a).await.unwrap();
            seed_outbox_row(&ba, 21, "chain/b", "test");
            let bb = st.brain(&bname).await.unwrap();
            seed_outbox_row(&bb, 22, "chain/c", "test");
            // Break every append INTO b, then go cold.
            let db = home.path().join("brains/chain/b/state.sqlite");
            let raw = rusqlite::Connection::open(&db).unwrap();
            raw.execute_batch(
                "CREATE TRIGGER kill_append BEFORE INSERT ON bus_events \
                 BEGIN SELECT RAISE(ABORT, 'b append down'); END;",
            )
            .unwrap();
        }
        let st = open_state(home.path());
        // Opening A runs the one recovery sweep in question.
        let _ba = st.brain(&a).await.unwrap();
        let raw_count = |brain: &str, sql: &str| -> i64 {
            let db = home.path().join("brains").join(brain).join("state.sqlite");
            rusqlite::Connection::open(db)
                .unwrap()
                .query_row(sql, [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            raw_count(
                "chain/a",
                "SELECT COUNT(*) FROM bus_outbox WHERE published_event_id IS NULL"
            ),
            1,
            "the failing A->B row stays unpublished and counted"
        );
        assert_eq!(
            raw_count(
                "chain/b",
                "SELECT COUNT(*) FROM bus_outbox WHERE published_event_id IS NULL"
            ),
            0,
            "B's healthy row was attempted in the same sweep"
        );
        assert_eq!(
            raw_count("chain/c", "SELECT COUNT(*) FROM bus_events"),
            1,
            "B->C delivered end to end in that sweep"
        );
    }
}
