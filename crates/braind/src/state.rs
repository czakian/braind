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

pub struct AppState {
    pub home: PathBuf,
    pub config: Config,
    pub registry: BrainRegistry,
    pub token: String,
    /// The single encoder (§5.1). There is no degraded/no-model state — `open`
    /// returns Err when candle can't load, and the daemon fails hard rather
    /// than swap geometries; tests inject a `HashEmbedder` double.
    pub embedder: Arc<dyn Embedder>,
    pub encoder: Arc<dyn LateInteractionEncoder>,
    sessions: RwLock<BTreeMap<String, Session>>,
    /// Index cache keyed by attach-set signature + brain versions.
    index_cache: RwLock<Option<(String, Arc<Index>)>>,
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
            embedder,
            encoder,
            sessions: RwLock::new(sessions),
            index_cache: RwLock::new(None),
            job_tokens: RwLock::new(BTreeMap::new()),
            vector_cache,
            loci: Mutex::new(BTreeMap::new()),
        }))
    }

    /// Mint a scoped token for one job run (§7.3): allowed brains + expiry.
    pub async fn mint_job_token(
        &self,
        job: &str,
        brains: Vec<BrainId>,
        ttl: std::time::Duration,
    ) -> String {
        let token = format!("bj_{}{}", ulid::Ulid::new(), ulid::Ulid::new());
        self.job_tokens.write().await.insert(
            token.clone(),
            JobScope {
                job: job.to_string(),
                brains,
                expires_at: chrono::Utc::now()
                    + chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::minutes(15)),
            },
        );
        token
    }

    /// Resolve a bearer token; expired job tokens are dropped on sight.
    pub async fn auth(&self, bearer: &str) -> Option<AuthLevel> {
        if bearer == self.token {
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
        let session = Session {
            id: format!("s_{}", ulid::Ulid::new()),
            brains,
            write_target,
            touched_at: chrono::Utc::now(),
        };
        let mut map = self.sessions.write().await;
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
        if chrono::Utc::now() - s.touched_at > chrono::Duration::hours(24) {
            let stale = s.id.clone();
            map.remove(&stale);
            persist_sessions(&self.home, &map)?;
            return Err(BrainError::SessionExpired(id.to_string()));
        }
        s.touched_at = chrono::Utc::now();
        let out = s.clone();
        // Persist the touch: expiry is judged from disk after a restart, so
        // an in-memory-only renewal would expire active sessions (§6).
        persist_sessions(&self.home, &map)?;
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
        if let Some((cached_sig, idx)) = self.index_cache.read().await.as_ref() {
            if *cached_sig == sig {
                return Ok(Arc::clone(idx));
            }
        }
        let mut records = Vec::new();
        for name in brains {
            let brain = self.registry.get(name).await?;
            use brain_core::store::Snapshot;
            for r in brain.snapshot().await?.scan().await? {
                records.push((name.clone(), r));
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
        *self.index_cache.write().await = Some((sig, Arc::clone(&idx)));
        Ok(idx)
    }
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
            fs::write(&path, &token)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            }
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
            Ok(f.sessions)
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
