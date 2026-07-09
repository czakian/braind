//! Config schema as types (§0.6): `~/.braind/config.toml`, per-brain
//! `brain.toml`, and export manifests. Full validation is PLAN ticket 1.7;
//! Phase 0 pins the shapes.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{BrainError, Result};

/// `~/.braind/config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub defaults: Defaults,
    #[serde(default)]
    pub embed: EmbedConfig,
    #[serde(default)]
    pub registry: RegistryConfig,
    #[serde(default)]
    pub seed: SeedConfig,
    #[serde(default)]
    pub maintenance: MaintenanceConfig,
    #[serde(default)]
    pub locus: LocusConfig,
}

impl Config {
    pub fn from_toml(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }
}

/// `[locus]` — query-stream drift telemetry knobs (§10.3 dilution-aware
/// dispatch routing). The locus is advisory telemetry for the caller's own
/// routing/reconciliation policy, never a server-side gate; these knobs tune
/// how it is computed, not what it permits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LocusConfig {
    /// EMA smoothing: `c_t = alpha·q_t + (1−alpha)·c_{t−1}` (SRM's
    /// empirically-stable 0.35 default — higher tracks faster, forgets
    /// faster).
    pub alpha: f32,
    /// Rolling step-drift window backing the relative seam boundary.
    pub window: usize,
    /// Seam fires when `step_drift > μ + seam_sensitivity·σ` over the window
    /// (the surprisal-style boundary; relative because cosines are not
    /// calibrated across queries or corpora).
    pub seam_sensitivity: f32,
    /// Observations required before a seam may fire — below this the window
    /// statistics are noise.
    pub min_history: usize,
}

impl Default for LocusConfig {
    fn default() -> Self {
        Self {
            alpha: 0.35,
            window: 16,
            seam_sensitivity: 1.0,
            min_history: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DaemonConfig {
    /// Localhost-only by default (§7.3).
    pub bind: String,
    /// 27246 = "BRAIN" on a phone keypad (§7.1).
    pub port: u16,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".into(),
            port: 27246,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    /// Global brains co-attached by auto-discovery (§8.2).
    #[serde(default)]
    pub attach: Vec<String>,
}

/// Hardware profile selection (§5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EmbedProfile {
    #[default]
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct EmbedConfig {
    /// Which encoder implementation serves this host (PLAN 2.2–2.3).
    /// `candle` requires a daemon built with the `candle` feature; if the
    /// models can't load, think degrades per §13.2 rather than mixing
    /// geometries (§5.1).
    #[serde(default)]
    pub backend: EmbedBackend,
    #[serde(default)]
    pub profile: EmbedProfile,
    /// e.g. "cuda:0" for the gpu profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Model download cache; defaults to `<BRAIND_HOME>/models`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_cache: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_budget_gb: Option<f32>,
    #[serde(default)]
    pub on_gpu_busy: GpuBusyPolicy,
}

/// The one real encoder backend. There is deliberately no `hash` option:
/// vectors from different encoders are geometrically incompatible (§5.1), so a
/// selectable hash backend is a footgun — a wrong or defaulted choice writes
/// hash-geometry vectors/centroids into a store later read with candle,
/// corrupting retrieval. When candle models are unavailable the daemon degrades
/// to lexical (no vectors written, §13.2), never a silent geometry swap. A
/// stale `backend = "hash"` config now fails to parse loudly instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EmbedBackend {
    #[default]
    Candle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum GpuBusyPolicy {
    #[default]
    Queue,
    CpuFallback,
}

/// Registry expansion & auto-creation policy (§8.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RegistryConfig {
    pub auto_create: bool,
    pub similarity_floor: f32,
    pub min_miss_cluster: u32,
    /// e.g. "30d".
    pub provisional_ttl: String,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            auto_create: true,
            similarity_floor: 0.35,
            min_miss_cluster: 3,
            provisional_ttl: "30d".into(),
        }
    }
}

/// Auto-seed policy (§12.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SeedConfig {
    pub rounds: u32,
    /// Notebook link dormancy window (§12.5), e.g. "60d".
    pub notebook_idle: String,
}

impl Default for SeedConfig {
    fn default() -> Self {
        Self {
            rounds: 3,
            notebook_idle: "60d".into(),
        }
    }
}

/// Scheduler configuration (§12.2). Job prompts themselves are toolbox
/// records (§10); this only carries cadence/targeting/runner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceConfig {
    /// Runner argv template; `{prompt}` is substituted.
    #[serde(default)]
    pub runner: Vec<String>,
    #[serde(default)]
    pub jobs: BTreeMap<String, JobConfig>,
    /// Brains no scheduled job ever touches, regardless of selector — the
    /// operational/audit brains (`maintenance-audit`) whose churn must not
    /// itself become maintenance work. Applied to every selector, not just
    /// the `*` wildcard (a project-scope audit brain is otherwise picked up
    /// by `active-projects` once it has records).
    #[serde(default)]
    pub exclude: Vec<String>,
}

// No deny_unknown_fields here: `extra` flattens job-specific knobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobConfig {
    /// "hourly" | "daily" | "weekly" | "nightly" | cron expr — parsed in Phase 4.
    pub cadence: String,
    /// Brain selector: "*", "active-projects", "active-today", or a name.
    pub brains: String,
    /// Job-specific knobs (promote's target_similarity + criteria, dream's
    /// transcripts, …) stay open until Phase 4 wires each job.
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, toml::Value>,
}

/// Per-brain `brain.toml` (§3.1, §8.2) — also carried in export manifests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrainConfig {
    pub name: String,
    pub scope: BrainScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Encoder pinning: vectors from different models never mix (§5.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<ModelPin>,
    /// Default co-attached global brains (§8.2).
    #[serde(default)]
    pub attach: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainScope {
    Global,
    Project,
    Plan,
}

/// A pinned model identity: what produced a brain's vectors (§5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelPin {
    /// e.g. "BAAI/bge-m3".
    pub model: String,
    /// HF revision hash (supply-chain hygiene, §13.2).
    pub revision: String,
    pub dim: usize,
}

/// Per-brain region manifest (§5.5 region manifests/leads): self-description
/// used by `suggest_brains` centroid ranking and the `brain_status` human
/// catalog. Written atomically to `<brain_dir>/manifest.json` by the
/// synthesize job (after its batch) and the direct `manifest` maintenance op.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainManifest {
    pub record_count: usize,
    pub tombstones: usize,
    /// Top topics by record count, descending, capped at 10.
    pub top_topics: Vec<(String, usize)>,
    /// Top tags by record count, descending, capped at 10.
    pub top_tags: Vec<(String, usize)>,
    /// Mean dense embedding of live "title + body-first-line" per record;
    /// None only when the brain has no live records (§5.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centroid: Option<Vec<f32>>,
    /// Encoder that produced the centroid; must match the query encoder for
    /// centroid-based ranking (§5.1: geometries never mix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<ModelPin>,
    pub refreshed_at: DateTime<Utc>,
}

impl BrainConfig {
    pub fn from_toml(s: &str) -> Result<Self> {
        let cfg: Self = toml::from_str(s)?;
        if cfg.name.is_empty() {
            return Err(BrainError::InvalidConfig(
                "brain name must be non-empty".into(),
            ));
        }
        if matches!(cfg.scope, BrainScope::Plan) && cfg.parent.is_none() {
            return Err(BrainError::InvalidConfig(
                "plan brains must declare a parent project brain (§3.1)".into(),
            ));
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_design_defaults() {
        let c = Config::default();
        assert_eq!(c.daemon.port, 27246);
        assert_eq!(c.daemon.bind, "127.0.0.1");
        assert_eq!(c.registry.similarity_floor, 0.35);
        assert_eq!(c.seed.rounds, 3);
    }

    /// Setting one knob must not require spelling out the whole section —
    /// a partially-specified table takes the daemon down at startup otherwise.
    #[test]
    fn partial_sections_fill_from_defaults() {
        let c = Config::from_toml("[daemon]\nport = 27300\n").unwrap();
        assert_eq!(c.daemon.port, 27300);
        assert_eq!(c.daemon.bind, "127.0.0.1");
        let c = Config::from_toml("[registry]\nauto_create = false\n").unwrap();
        assert!(!c.registry.auto_create);
        assert_eq!(c.registry.min_miss_cluster, 3);
        let c = Config::from_toml("[seed]\nrounds = 5\n").unwrap();
        assert_eq!(c.seed.rounds, 5);
        assert_eq!(c.seed.notebook_idle, "60d");
    }

    #[test]
    fn parses_design_doc_example() {
        let toml = r#"
            [defaults]
            attach = ["perf", "build-test"]

            [maintenance]
            runner = ["claude", "-p", "{prompt}", "--permission-mode", "dontAsk"]
            exclude = ["maintenance-audit"]

            [maintenance.jobs.observe]
            cadence = "hourly"
            brains = "active-projects"

            [maintenance.jobs.dream]
            cadence = "nightly"
            brains = "active-today"
            transcripts = ["~/.claude/projects"]

            [registry]
            auto_create = true
            similarity_floor = 0.35
            min_miss_cluster = 3
            provisional_ttl = "30d"
        "#;
        let c = Config::from_toml(toml).unwrap();
        assert_eq!(c.defaults.attach, vec!["perf", "build-test"]);
        assert_eq!(c.maintenance.jobs["observe"].cadence, "hourly");
        assert!(c.maintenance.jobs["dream"]
            .extra
            .contains_key("transcripts"));
        assert_eq!(c.maintenance.exclude, vec!["maintenance-audit"]);
    }

    #[test]
    fn maintenance_exclude_round_trips_and_defaults_empty() {
        // Absent `exclude` defaults to empty, not a parse error.
        let c = Config::from_toml("[maintenance]\nrunner = []\n").unwrap();
        assert!(c.maintenance.exclude.is_empty());
        // Present `exclude` survives a serialize → parse round trip.
        let toml = toml::to_string(&c.maintenance).unwrap();
        let back: MaintenanceConfig = toml::from_str(&toml).unwrap();
        assert_eq!(back.exclude, c.maintenance.exclude);
    }

    #[test]
    fn default_backend_is_candle() {
        assert_eq!(Config::default().embed.backend, EmbedBackend::Candle);
    }

    #[test]
    fn hash_backend_is_rejected() {
        // §5.1: there is no selectable hash backend — a stale `backend = "hash"`
        // config fails loudly rather than silently writing incompatible geometry.
        assert!(Config::from_toml("[embed]\nbackend = \"hash\"\n").is_err());
    }

    #[test]
    fn plan_brain_requires_parent() {
        let toml = r#"
            name = "plan--refactor-1"
            scope = "plan"
        "#;
        assert!(BrainConfig::from_toml(toml).is_err());

        let ok = r#"
            name = "plan--refactor-1"
            scope = "plan"
            parent = "project--braind-a1b2c3d4"
        "#;
        assert!(BrainConfig::from_toml(ok).is_ok());
    }
}
