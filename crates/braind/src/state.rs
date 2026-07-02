//! Daemon state: registry, sessions (persisted, §6 durability), auth token,
//! and the per-brain index cache for retrieval.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_core::brain::BrainRegistry;
use brain_core::config::Config;
use brain_core::error::{BrainError, Result};
use brain_core::record::BrainId;
use brain_core::store::Version;
use brain_embed::hash_embed::HashEmbedder;
use brain_embed::retrieval::Index;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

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

pub struct AppState {
    pub home: PathBuf,
    pub config: Config,
    pub registry: BrainRegistry,
    pub token: String,
    pub embedder: HashEmbedder,
    sessions: RwLock<BTreeMap<String, Session>>,
    /// Index cache keyed by attach-set signature + brain versions.
    index_cache: RwLock<Option<(String, Arc<Index>)>>,
}

impl AppState {
    pub async fn open(home: impl AsRef<Path>) -> Result<Arc<Self>> {
        let home = home.as_ref().to_path_buf();
        fs::create_dir_all(home.join("state"))?;
        let config = match fs::read_to_string(home.join("config.toml")) {
            Ok(s) => Config::from_toml(&s)?,
            Err(_) => Config::default(),
        };
        let registry = BrainRegistry::open(home.join("brains")).await?;
        let token = load_or_create_token(&home)?;
        let sessions = load_sessions(&home)?;
        Ok(Arc::new(Self {
            home,
            config,
            registry,
            token,
            embedder: HashEmbedder::new(64),
            sessions: RwLock::new(sessions),
            index_cache: RwLock::new(None),
        }))
    }

    pub async fn create_session(&self, brains: Vec<BrainId>, write_target: BrainId) -> Result<Session> {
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
        Ok(s.clone())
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
        let idx = Arc::new(
            Index::build(records, &self.embedder, &self.embedder)
                .await
                .map_err(|e| BrainError::InvalidConfig(format!("index build: {e}")))?,
        );
        *self.index_cache.write().await = Some((sig, Arc::clone(&idx)));
        Ok(idx)
    }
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
