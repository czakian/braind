//! Configuration (`[decide]` in `~/.braind/config.toml`) and provider registry.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::budget::BudgetLimits;
use crate::error::{DecideError, Result};
use crate::providers::fixture::FixtureProvider;
use crate::providers::gemini::{
    GeminiDecisionsConfig, GeminiDecisionsProvider, DEFAULT_GEMINI_DECISIONS_ENDPOINT,
    DEFAULT_GEMINI_DECISION_MODEL,
};
use crate::providers::openai::{OpenAiCompatConfig, OpenAiCompatProvider};
use crate::DecisionProvider;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    GeminiDecisions,
    OpenaiCompat,
    Fixture,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProviderProfileConfig {
    pub kind: ProviderKind,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub supports_images: Option<bool>,
    pub use_logprobs: Option<bool>,
    pub timeout_secs: u64,
    pub budget: BudgetLimits,
}

impl Default for ProviderProfileConfig {
    fn default() -> Self {
        Self {
            kind: ProviderKind::GeminiDecisions,
            model: None,
            endpoint: None,
            api_key_file: None,
            api_key_env: None,
            supports_images: None,
            use_logprobs: None,
            timeout_secs: 30,
            budget: BudgetLimits::free_tier(),
        }
    }
}

/// Top-level `[decide]` table in `~/.braind/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DecideConfig {
    /// Default provider profile name (`"gemini"` when omitted).
    pub default: String,
    /// Named provider profiles. When omitted, `"gemini"` (`gemini-decision-2`)
    /// and `"fixture"` are registered automatically.
    pub providers: BTreeMap<String, ProviderProfileConfig>,
}

impl Default for DecideConfig {
    fn default() -> Self {
        Self {
            default: "gemini".into(),
            providers: BTreeMap::new(),
        }
    }
}

pub struct DecisionRegistry {
    default_profile: String,
    providers: BTreeMap<String, Arc<dyn DecisionProvider>>,
}

impl DecisionRegistry {
    pub fn from_config(cfg: &DecideConfig, default_home: Option<&std::path::Path>) -> Result<Self> {
        let mut providers: BTreeMap<String, Arc<dyn DecisionProvider>> = BTreeMap::new();

        for (name, profile) in &cfg.providers {
            let provider = build_provider(name, profile, default_home)?;
            providers.insert(name.clone(), provider);
        }

        if !providers.contains_key("gemini") {
            let key_file = default_home
                .map(|h| h.join("gemini_api_key"))
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(|h| PathBuf::from(h).join(".braind/gemini_api_key"))
                });
            let gcfg = GeminiDecisionsConfig {
                profile_name: "gemini".into(),
                api_key_file: key_file,
                ..GeminiDecisionsConfig::default()
            };
            providers.insert("gemini".into(), Arc::new(GeminiDecisionsProvider::new(gcfg)?));
        }

        if !providers.contains_key("fixture") {
            providers.insert("fixture".into(), Arc::new(FixtureProvider::new("fixture")));
        }

        if !providers.contains_key(&cfg.default) {
            return Err(DecideError::Config(format!(
                "[decide] default = {:?} is not in configured providers ({:?})",
                cfg.default,
                providers.keys().collect::<Vec<_>>()
            )));
        }

        Ok(Self {
            default_profile: cfg.default.clone(),
            providers,
        })
    }

    pub fn default_profile(&self) -> &str {
        &self.default_profile
    }

    pub fn profile_names(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }

    pub fn get(&self, profile: Option<&str>) -> Result<Arc<dyn DecisionProvider>> {
        let name = profile.unwrap_or(&self.default_profile);
        self.providers
            .get(name)
            .cloned()
            .ok_or_else(|| DecideError::UnknownProvider(name.to_string()))
    }
}

fn build_provider(
    name: &str,
    p: &ProviderProfileConfig,
    default_home: Option<&std::path::Path>,
) -> Result<Arc<dyn DecisionProvider>> {
    let timeout = Duration::from_secs(p.timeout_secs.max(1));
    match p.kind {
        ProviderKind::GeminiDecisions => {
            let fallback_key_file = p.api_key_file.clone().or_else(|| {
                default_home
                    .map(|h| h.join("gemini_api_key"))
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(|h| PathBuf::from(h).join(".braind/gemini_api_key"))
                    })
            });
            let cfg = GeminiDecisionsConfig {
                profile_name: name.into(),
                model: p
                    .model
                    .clone()
                    .unwrap_or_else(|| DEFAULT_GEMINI_DECISION_MODEL.into()),
                endpoint: p
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| DEFAULT_GEMINI_DECISIONS_ENDPOINT.into()),
                api_key_file: fallback_key_file,
                api_key_env: Some(
                    p.api_key_env
                        .clone()
                        .unwrap_or_else(|| "GEMINI_API_KEY".into()),
                ),
                timeout,
                budget: p.budget,
            };
            Ok(Arc::new(GeminiDecisionsProvider::new(cfg)?))
        }
        ProviderKind::OpenaiCompat => {
            let cfg = OpenAiCompatConfig {
                profile_name: name.into(),
                model: p
                    .model
                    .clone()
                    .unwrap_or_else(|| "local-decision-model".into()),
                base_url: p
                    .endpoint
                    .clone()
                    .unwrap_or_else(|| "http://127.0.0.1:8000/v1".into()),
                api_key_file: p.api_key_file.clone(),
                api_key_env: p
                    .api_key_env
                    .clone()
                    .or_else(|| Some("OPENAI_API_KEY".into())),
                supports_images: p.supports_images.unwrap_or(false),
                use_logprobs: p.use_logprobs.unwrap_or(false),
                timeout,
                budget: p.budget,
            };
            Ok(Arc::new(OpenAiCompatProvider::new(cfg)?))
        }
        ProviderKind::Fixture => Ok(Arc::new(FixtureProvider::new(name))),
    }
}
