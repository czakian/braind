//! Daemon state: registry, sessions (persisted, §6 durability), auth token,
//! and the per-brain index cache for retrieval.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_core::brain::BrainRegistry;
use brain_core::config::{Config, EmbedBackend};
use brain_core::error::{BrainError, Result};
use brain_core::record::BrainId;
use brain_core::store::Version;
use brain_embed::retrieval::Index;
use brain_embed::vectors::{build_index_cached, VectorCache};
use brain_embed::{Embedder, LateInteractionEncoder};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};

/// A braind session (§3.4/§8.3): attach set + write target. Deliberately
/// not an MCP transport session (§7.2) — shared across connections.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub brains: Vec<BrainId>,
    pub write_target: BrainId,
    pub touched_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Default, Serialize, Deserialize)]
struct SessionFile {
    sessions: BTreeMap<String, Session>,
}

/// A scoped maintenance token (§7.3): the job's write surface, hard expiry.
/// Deliberately not persisted — a daemon restart invalidates outstanding
/// tokens and the job simply re-runs at its next cadence.
#[derive(Debug, Clone)]
pub struct JobScope {
    pub job: String,
    pub brains: Vec<BrainId>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

/// How a bearer token resolved: the host token (full surface) or a live
/// job scope.
pub enum AuthLevel {
    Full,
    Job(JobScope),
}

/// Index cache entries kept per distinct attach-set signature. One slot
/// thrashed a full rebuild whenever two agents alternated attach sets.
const INDEX_CACHE_SLOTS: usize = 4;

pub struct AppState {
    pub home: PathBuf,
    pub config: Config,
    pub registry: BrainRegistry,
    pub token: String,
    /// This host's name, resolved once — actor/origin provenance on every
    /// write reads it (HOSTNAME isn't exported under systemd/cron, so the
    /// env-var-per-call approach recorded "localhost" for daemon writes).
    pub hostname: String,
    /// The single encoder (§5.1). There is no degraded/no-model state — `open`
    /// returns Err when candle can't load, and the daemon fails hard rather
    /// than swap geometries; tests inject a `HashEmbedder` double.
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
    sessions: RwLock<BTreeMap<String, Session>>,
    /// Small LRU of retrieval indexes keyed by attach-set signature + brain
    /// versions (most-recent first).
    index_cache: RwLock<Vec<(String, Arc<Index>)>>,
    /// Live scoped job tokens (§7.3), keyed by token string.
    job_tokens: RwLock<BTreeMap<String, JobScope>>,
    /// Persistent chunk vectors keyed by (model, content hash) — rebuilds
    /// only embed new content; the cosine gates read stable vectors (§4).
    vector_cache: Mutex<VectorCache>,
    /// Per-brain query-stream loci (§10.3 drift telemetry), keyed by brain
    /// name. In-memory working set over the `<brain>/locus.json` sidecars —
    /// the mutex serializes concurrent focused thinks so observations never
    /// clobber each other (telemetry, not knowledge: not journaled).
    pub loci: Mutex<BTreeMap<String, brain_embed::locus::LocusState>>,
    /// Per-brain read-modify-write locks for the tool handlers. The brain's
    /// own writer lock covers journal+commit only; a handler's
    /// find→mutate→apply span is not covered, so two concurrent mutations of
    /// one record silently lost the first writer's acknowledged change.
    /// Handlers hold this across the whole span (§6 MRSW at the daemon
    /// layer).
    mutation_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    /// Serializes taxonomy.toml load→merge→save (host-global state shared by
    /// every brain's maintenance).
    pub taxonomy_lock: Mutex<()>,
}

impl AppState {
    pub async fn open(home: impl AsRef<Path>) -> Result<Arc<Self>> {
        let home = home.as_ref().to_path_buf();
        let config = load_config(&home)?;
        // No encoder → Err (fail hard, §5.1): main exits rather than serve
        // without the one geometry. There is no degraded fallback.
        let (embedder, encoder) = open_embed(&home, &config).await?;
        Self::build(home, config, embedder, encoder).await
    }

    /// Test-only: inject a specific embedder/encoder, bypassing the config
    /// backend. Production has exactly one backend (candle) and no hash option
    /// (§5.1: mixed geometries corrupt retrieval); tests that must exercise
    /// embedder-dependent paths (the cosine dedup gate, centroids, semantic
    /// ranking) inject a deterministic `HashEmbedder` double here — it lives in
    /// a throwaway store and never persists to a production brain.
    pub async fn open_with_embedder(
        home: impl AsRef<Path>,
        embedder: Arc<dyn Embedder>,
        encoder: Arc<dyn LateInteractionEncoder>,
    ) -> Result<Arc<Self>> {
        let home = home.as_ref().to_path_buf();
        let config = load_config(&home)?;
        Self::build(home, config, embedder, encoder).await
    }

    async fn build(
        home: PathBuf,
        config: Config,
        embedder: Arc<dyn Embedder>,
        encoder: Arc<dyn LateInteractionEncoder>,
    ) -> Result<Arc<Self>> {
        let registry = BrainRegistry::open(home.join("brains")).await?;
        let token = load_or_create_token(&home)?;
        let sessions = load_sessions(&home)?;
        let pin = embedder.id();
        let vector_cache = Mutex::new(VectorCache::open(
            &home.join("vectors"),
            &format!("{}@{}", pin.model, pin.revision),
        ));
        Ok(Arc::new(Self {
            home,
            config,
            registry,
            token,
            hostname: resolve_hostname(),
            embedder,
            encoder,
            sessions: RwLock::new(sessions),
            index_cache: RwLock::new(Vec::new()),
            job_tokens: RwLock::new(BTreeMap::new()),
            vector_cache,
            loci: Mutex::new(BTreeMap::new()),
            mutation_locks: Mutex::new(BTreeMap::new()),
            taxonomy_lock: Mutex::new(()),
        }))
    }

    /// The per-brain handler mutation lock (see `mutation_locks`). Callers
    /// hold the guard across their whole read-modify-write span.
    pub async fn lock_brain(&self, brain: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut map = self.mutation_locks.lock().await;
            Arc::clone(map.entry(brain.to_string()).or_default())
        };
        lock.lock_owned().await
    }

    /// Mint a scoped token for one job run (§7.3): allowed brains + expiry.
    /// The TTL ceiling (1d) is enforced HERE — not only at the HTTP handler —
    /// so no internal caller can mint an eternal token. There is deliberately
    /// no floor: a too-short TTL fails closed (the token just expires), and
    /// the HTTP path already floors at 60s.
    pub async fn mint_job_token(
        &self,
        job: &str,
        brains: Vec<BrainId>,
        ttl: std::time::Duration,
    ) -> String {
        let ttl_secs = ttl.as_secs().min(86_400);
        let token = format!("bj_{}{}", ulid::Ulid::new(), ulid::Ulid::new());
        self.job_tokens.write().await.insert(
            token.clone(),
            JobScope {
                job: job.to_string(),
                brains,
                expires_at: chrono::Utc::now() + chrono::Duration::seconds(ttl_secs as i64),
            },
        );
        token
    }

    /// Resolve a bearer token; expired job tokens are dropped on sight.
    pub async fn auth(&self, bearer: &str) -> Option<AuthLevel> {
        if constant_time_eq(bearer.as_bytes(), self.token.as_bytes()) {
            return Some(AuthLevel::Full);
        }
        let mut map = self.job_tokens.write().await;
        match map.get(bearer) {
            Some(scope) if scope.expires_at > chrono::Utc::now() => {
                Some(AuthLevel::Job(scope.clone()))
            }
            Some(_) => {
                map.remove(bearer);
                None
            }
            None => None,
        }
    }

    /// Read a session without touching/expiring it (harvest scoping).
    pub async fn session_peek(&self, id: &str) -> Option<Session> {
        self.sessions.read().await.get(id).cloned()
    }

    pub async fn create_session(
        &self,
        brains: Vec<BrainId>,
        write_target: BrainId,
    ) -> Result<Session> {
        let now = chrono::Utc::now();
        let session = Session {
            id: format!("s_{}", ulid::Ulid::new()),
            brains,
            write_target,
            touched_at: now,
        };
        let mut map = self.sessions.write().await;
        // Opportunistic sweep so a long-lived daemon's session file doesn't
        // accumulate every expired attach ever made.
        let cutoff = now - chrono::Duration::hours(24);
        map.retain(|_, s| s.touched_at > cutoff);
        map.insert(session.id.clone(), session.clone());
        persist_sessions(&self.home, &map)?;
        Ok(session)
    }

    /// Sessions idle-expire after 24h (§8.3); touching renews.
    pub async fn session(&self, id: &str) -> Result<Session> {
        let mut map = self.sessions.write().await;
        let s = map
            .get_mut(id)
            .ok_or_else(|| BrainError::SessionExpired(id.to_string()))?;
        let now = chrono::Utc::now();
        if now - s.touched_at > chrono::Duration::hours(24) {
            let stale = s.id.clone();
            map.remove(&stale);
            persist_sessions(&self.home, &map)?;
            return Err(BrainError::SessionExpired(id.to_string()));
        }
        // Persist the touch — expiry is judged from disk after a restart, so
        // an in-memory-only renewal would expire active sessions (§6) — but
        // debounced: rewriting sessions.json on EVERY tool call is one full
        // blocking file write per request, and losing ≤60s of touch
        // freshness against a 24h expiry is immaterial.
        let persist = now - s.touched_at > chrono::Duration::seconds(60);
        s.touched_at = now;
        let out = s.clone();
        if persist {
            persist_sessions(&self.home, &map)?;
        }
        Ok(out)
    }

    pub async fn update_session(&self, session: Session) -> Result<()> {
        let mut map = self.sessions.write().await;
        map.insert(session.id.clone(), session);
        persist_sessions(&self.home, &map)?;
        Ok(())
    }

    /// Build (or reuse) the retrieval index over an attach set. Cache key =
    /// brains + their store versions, so read-after-write holds: any commit
    /// bumps a version and invalidates (§4 index freshness).
    pub async fn index_for(&self, brains: &[BrainId]) -> Result<Arc<Index>> {
        let mut sig = String::new();
        let mut versions: Vec<(BrainId, Version)> = Vec::new();
        for name in brains {
            let brain = self.registry.get(name).await?;
            versions.push((name.clone(), brain.version().await));
        }
        versions.sort();
        for (b, v) in &versions {
            sig.push_str(&format!("{b}@{v};"));
        }
        {
            let mut cache = self.index_cache.write().await;
            if let Some(pos) = cache.iter().position(|(s, _)| *s == sig) {
                // Move-to-front LRU touch.
                let hit = cache.remove(pos);
                let idx = Arc::clone(&hit.1);
                cache.insert(0, hit);
                return Ok(idx);
            }
        }
        let mut records = Vec::new();
        for name in brains {
            let brain = self.registry.get(name).await?;
            use brain_core::store::Snapshot;
            for r in brain.snapshot().await?.records().values() {
                records.push((name.clone(), r.clone()));
            }
        }
        let idx = {
            let mut cache = self.vector_cache.lock().await;
            let (idx, texts) =
                build_index_cached(records, &*self.embedder, &*self.encoder, &mut cache)
                    .await
                    .map_err(|e| BrainError::InvalidConfig(format!("index build: {e}")))?;
            if let Err(err) = cache.flush(texts.iter()) {
                tracing::warn!("vector cache flush failed (rebuild cost only): {err}");
            }
            Arc::new(idx)
        };
        let mut cache = self.index_cache.write().await;
        cache.retain(|(s, _)| *s != sig);
        cache.insert(0, (sig, Arc::clone(&idx)));
        cache.truncate(INDEX_CACHE_SLOTS);
        Ok(idx)
    }
}

/// This host's name for write provenance: $HOSTNAME when exported (interactive
/// shells), else the kernel's (systemd/cron services see no HOSTNAME), else
/// "localhost".
fn resolve_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    if let Ok(h) = fs::read_to_string("/proc/sys/kernel/hostname") {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    "localhost".into()
}

/// Length-safe constant-time byte comparison for the host token — an
/// early-exit `==` leaks a prefix-length timing signal.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

type EmbedPair = (Arc<dyn Embedder>, Arc<dyn LateInteractionEncoder>);

/// Read `<home>/config.toml` (defaulting when absent) after ensuring the
/// state dir exists — shared by `open` and the test-only `open_with_embedder`.
fn load_config(home: &Path) -> Result<Config> {
    fs::create_dir_all(home.join("state"))?;
    match fs::read_to_string(home.join("config.toml")) {
        Ok(s) => Config::from_toml(&s),
        Err(_) => Ok(Config::default()),
    }
}

/// Select the embedding backend (PLAN 2.1–2.3). Candle is the only backend
/// (§5.1: mixed geometries corrupt retrieval); a load failure is a hard Err,
/// never a degraded fallback.
async fn open_embed(home: &Path, config: &Config) -> Result<EmbedPair> {
    match config.embed.backend {
        EmbedBackend::Candle => open_candle(home, config).await,
    }
}

#[cfg(feature = "candle")]
async fn open_candle(home: &Path, config: &Config) -> Result<EmbedPair> {
    let cache = config
        .embed
        .model_cache
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("models"));
    match brain_embed::candle_embed::load(&cache, config.embed.device.as_deref()).await {
        Ok(m) => Ok((m.embedder, m.encoder)),
        Err(e) => Err(BrainError::InvalidConfig(format!(
            "candle models unavailable ({e}) — refusing to serve without an encoder (§5.1). \
             Ensure the models load ([embed] device/model_cache), or rebuild."
        ))),
    }
}

#[cfg(not(feature = "candle"))]
async fn open_candle(_home: &Path, _config: &Config) -> Result<EmbedPair> {
    Err(BrainError::InvalidConfig(
        "built without the `candle` feature — no encoder available (§5.1). Rebuild with \
         --features candle,cuda (GPU) or --features candle (CPU)."
            .into(),
    ))
}

fn load_or_create_token(home: &Path) -> Result<String> {
    let path = home.join("token");
    match fs::read_to_string(&path) {
        Ok(t) => Ok(t.trim().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let token = format!("bt_{}{}", ulid::Ulid::new(), ulid::Ulid::new());
            // Created 0600 from the first byte — write-then-chmod left a
            // world-readable window under umask 022 at first boot.
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            use std::io::Write as _;
            opts.open(&path)?.write_all(token.as_bytes())?;
            Ok(token)
        }
        Err(e) => Err(e.into()),
    }
}

fn sessions_path(home: &Path) -> PathBuf {
    home.join("state").join("sessions.json")
}

fn load_sessions(home: &Path) -> Result<BTreeMap<String, Session>> {
    match fs::read(sessions_path(home)) {
        Ok(bytes) => {
            let f: SessionFile = serde_json::from_slice(&bytes)?;
            // Sweep expired sessions at load — they are otherwise removed
            // only if their exact id is touched again, so sessions.json
            // grew without bound.
            let cutoff = chrono::Utc::now() - chrono::Duration::hours(24);
            Ok(f.sessions
                .into_iter()
                .filter(|(_, s)| s.touched_at > cutoff)
                .collect())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// Checkpoint on change (§6 durability: a reboot costs a re-attach at most,
/// and only for expired ids).
fn persist_sessions(home: &Path, map: &BTreeMap<String, Session>) -> Result<()> {
    let f = SessionFile {
        sessions: map.clone(),
    };
    let tmp = sessions_path(home).with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&f)?)?;
    fs::rename(tmp, sessions_path(home))?;
    Ok(())
}
