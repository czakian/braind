//! Configuration (`[decide]` in `~/.braind/config.toml`) and provider registry.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::budget::{BudgetGuard, BudgetLimits};
use crate::compare::{decide_many, validate_profile_list, MultiDecisionResponse};
use crate::error::{DecideError, Result};
use crate::providers::fixture::FixtureProvider;
use crate::providers::gemini::{
    resolve_gemini_sources, GeminiDecisionsConfig, GeminiDecisionsProvider,
    DEFAULT_GEMINI_DECISIONS_ENDPOINT, DEFAULT_GEMINI_DECISION_MODEL,
};
use crate::providers::openai::{OpenAiCompatConfig, OpenAiCompatProvider};
use crate::providers::openai_decisions::{
    resolve_openai_decisions_sources, OpenAiDecisionsConfig, OpenAiDecisionsProvider,
    DEFAULT_OPENAI_DECISIONS_ENDPOINT, DEFAULT_OPENAI_DECISION_MODEL,
};
use crate::{DecisionProvider, DecisionRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    GeminiDecisions,
    OpenaiDecisions,
    OpenaiCompat,
    Fixture,
}

/// One `[decide.providers.<name>]` table. A key that the selected kind does not
/// read is a configuration error.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProviderProfileConfig {
    /// Required, except for the reserved names `gemini`, `openai` and
    /// `fixture`, which imply their own kind.
    pub kind: Option<ProviderKind>,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub prompt_cache_key: Option<String>,
    pub supports_images: Option<bool>,
    pub use_logprobs: Option<bool>,
    pub max_output_tokens: Option<u64>,
    /// Request timeout in seconds (30 when omitted).
    pub timeout_secs: Option<u64>,
    pub budget: BudgetLimits,
}

impl Default for ProviderProfileConfig {
    fn default() -> Self {
        Self {
            kind: None,
            model: None,
            endpoint: None,
            api_key_file: None,
            api_key_env: None,
            prompt_cache_key: None,
            supports_images: None,
            use_logprobs: None,
            max_output_tokens: None,
            timeout_secs: None,
            budget: BudgetLimits::unbounded(),
        }
    }
}

/// Top-level `[decide]` table in `~/.braind/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DecideConfig {
    /// Default provider profile name (`"gemini"` when omitted).
    pub default: String,
    /// Named provider profiles. When omitted, `"gemini"` (`gemini-decision-2`),
    /// `"openai"` (`gpt-6-luna`), and `"fixture"` are registered automatically.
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

fn is_loopback_endpoint(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn quota_scope_key(
    kind: ProviderKind,
    endpoint: &str,
    api_key_file: &Option<PathBuf>,
    api_key_env: &Option<String>,
) -> String {
    let host = endpoint
        .split("://")
        .nth(1)
        .unwrap_or(endpoint)
        .split('/')
        .next()
        .unwrap_or("");
    format!("{kind:?}|{host}|{api_key_file:?}|{api_key_env:?}")
}

impl DecisionRegistry {
    pub fn from_config(cfg: &DecideConfig, default_home: Option<&std::path::Path>) -> Result<Self> {
        Self::from_config_in(cfg, default_home, None)
    }

    /// [`Self::from_config`] with finite budget caps counted in `coord_dir`
    /// instead of the host user's coordination directory.
    pub fn from_config_in(
        cfg: &DecideConfig,
        default_home: Option<&std::path::Path>,
        coord_dir: Option<&std::path::Path>,
    ) -> Result<Self> {
        let mut providers: BTreeMap<String, Arc<dyn DecisionProvider>> = BTreeMap::new();
        // Share a single observational/optional-cap BudgetGuard across profiles targeting the same scope.
        let mut shared_guards = SharedGuards {
            coord_dir,
            by_scope: BTreeMap::new(),
        };

        for (name, profile) in &cfg.providers {
            let provider = build_provider(name, profile, default_home, &mut shared_guards)?;
            providers.insert(name.clone(), provider);
        }

        if !providers.contains_key("gemini") {
            let kind = ProviderKind::GeminiDecisions;
            let default_profile = ProviderProfileConfig {
                kind: Some(kind),
                ..ProviderProfileConfig::default()
            };
            let endpoint = default_profile
                .endpoint
                .clone()
                .unwrap_or_else(|| DEFAULT_GEMINI_DECISIONS_ENDPOINT.into());
            let (api_key_file, api_key_env) = resolve_gemini_sources(
                &endpoint,
                &default_profile.api_key_file,
                &default_profile.api_key_env,
                default_home,
            );
            let scope = quota_scope_key(kind, &endpoint, &api_key_file, &api_key_env);
            // If an explicit profile already registered this default Gemini quota scope
            // (e.g. `default = "careful"` with restrictive limits), inherit its limits for
            // the implicit fallback `"gemini"` profile instead of falsely conflicting.
            let mut effective_profile = default_profile;
            if let Some(existing) = shared_guards.by_scope.get(&scope) {
                effective_profile.budget = existing.limits();
            }
            let provider = build_provider(
                "gemini",
                &effective_profile,
                default_home,
                &mut shared_guards,
            )?;
            providers.insert("gemini".into(), provider);
        }

        if !providers.contains_key("openai") {
            let kind = ProviderKind::OpenaiDecisions;
            let mut default_profile = ProviderProfileConfig {
                kind: Some(kind),
                ..ProviderProfileConfig::default()
            };
            let endpoint = DEFAULT_OPENAI_DECISIONS_ENDPOINT.to_string();
            let (api_key_file, api_key_env) = resolve_openai_decisions_sources(
                &endpoint,
                &default_profile.api_key_file,
                &default_profile.api_key_env,
                default_home,
            );
            let scope = quota_scope_key(kind, &endpoint, &api_key_file, &api_key_env);
            if let Some(existing) = shared_guards.by_scope.get(&scope) {
                default_profile.budget = existing.limits();
            }
            let provider =
                build_provider("openai", &default_profile, default_home, &mut shared_guards)?;
            providers.insert("openai".into(), provider);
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

    /// Resolve every named profile, preflight all of them before any network
    /// call or budget spend, and execute them concurrently against `request`.
    pub async fn decide_many(
        &self,
        profiles: &[String],
        request: &DecisionRequest,
    ) -> Result<MultiDecisionResponse> {
        validate_profile_list(profiles)?;
        let mut selected = Vec::with_capacity(profiles.len());
        for name in profiles {
            selected.push(self.get(Some(name.as_str()))?);
        }
        decide_many(selected, request).await
    }
}

/// One guard per quota scope, so profiles of a registry share it.
struct SharedGuards<'a> {
    coord_dir: Option<&'a std::path::Path>,
    by_scope: BTreeMap<String, Arc<BudgetGuard>>,
}

fn shared_guard_for_scope(
    shared_guards: &mut SharedGuards<'_>,
    scope: String,
    profile_name: &str,
    budget: BudgetLimits,
) -> Result<Arc<BudgetGuard>> {
    if let Some(existing) = shared_guards.by_scope.get(&scope) {
        if existing.limits() != budget {
            return Err(DecideError::Config(format!(
                "profile {profile_name:?} shares quota scope {scope:?} with conflicting budget limits ({budget:?} vs {:?})",
                existing.limits()
            )));
        }
        return Ok(Arc::clone(existing));
    }
    let coord_dir = shared_guards.coord_dir.map(PathBuf::from);
    let guard = Arc::new(BudgetGuard::persistent(budget, coord_dir, &scope));
    shared_guards.by_scope.insert(scope, Arc::clone(&guard));
    Ok(guard)
}

/// The configured kind, or the one a reserved profile name implies.
fn resolve_kind(name: &str, p: &ProviderProfileConfig) -> Result<ProviderKind> {
    if let Some(kind) = p.kind {
        return Ok(kind);
    }
    match name {
        "gemini" => Ok(ProviderKind::GeminiDecisions),
        "openai" => Ok(ProviderKind::OpenaiDecisions),
        "fixture" => Ok(ProviderKind::Fixture),
        _ => Err(DecideError::Config(format!(
            "profile {name:?} needs `kind` (gemini_decisions, openai_decisions, openai_compat \
             or fixture); only the names gemini, openai and fixture imply one"
        ))),
    }
}

fn reject_unused_fields(name: &str, kind: ProviderKind, p: &ProviderProfileConfig) -> Result<()> {
    let networked = kind != ProviderKind::Fixture;
    let compat = kind == ProviderKind::OpenaiCompat;
    // (key, set in this table, read by this kind)
    let fields = [
        ("model", p.model.is_some(), networked),
        ("endpoint", p.endpoint.is_some(), networked),
        ("api_key_file", p.api_key_file.is_some(), networked),
        ("api_key_env", p.api_key_env.is_some(), networked),
        ("timeout_secs", p.timeout_secs.is_some(), networked),
        ("budget", !p.budget.is_unbounded(), networked),
        (
            "prompt_cache_key",
            p.prompt_cache_key.is_some(),
            kind == ProviderKind::OpenaiDecisions,
        ),
        ("supports_images", p.supports_images.is_some(), compat),
        ("use_logprobs", p.use_logprobs.is_some(), compat),
        ("max_output_tokens", p.max_output_tokens.is_some(), compat),
    ];
    match fields.iter().find(|(_, set, read)| *set && !*read) {
        Some((key, ..)) => Err(DecideError::Config(format!(
            "profile {name:?}: `{key}` does not apply to kind {kind:?}"
        ))),
        None => Ok(()),
    }
}

fn build_provider(
    name: &str,
    p: &ProviderProfileConfig,
    default_home: Option<&std::path::Path>,
    shared_guards: &mut SharedGuards<'_>,
) -> Result<Arc<dyn DecisionProvider>> {
    let kind = resolve_kind(name, p)?;
    reject_unused_fields(name, kind, p)?;
    let timeout = Duration::from_secs(p.timeout_secs.unwrap_or(30).max(1));
    match kind {
        ProviderKind::GeminiDecisions => {
            let endpoint = p
                .endpoint
                .clone()
                .unwrap_or_else(|| DEFAULT_GEMINI_DECISIONS_ENDPOINT.into());
            let (api_key_file, api_key_env) =
                resolve_gemini_sources(&endpoint, &p.api_key_file, &p.api_key_env, default_home);
            let scope = quota_scope_key(kind, &endpoint, &api_key_file, &api_key_env);
            let guard = shared_guard_for_scope(shared_guards, scope, name, p.budget)?;
            let cfg = GeminiDecisionsConfig {
                profile_name: name.into(),
                model: p
                    .model
                    .clone()
                    .unwrap_or_else(|| DEFAULT_GEMINI_DECISION_MODEL.into()),
                endpoint,
                api_key_file,
                api_key_env,
                timeout,
                budget: p.budget,
            };
            Ok(Arc::new(GeminiDecisionsProvider::with_shared_budget(
                cfg, guard,
            )?))
        }
        ProviderKind::OpenaiDecisions => {
            let endpoint = p
                .endpoint
                .clone()
                .unwrap_or_else(|| DEFAULT_OPENAI_DECISIONS_ENDPOINT.into());
            let (api_key_file, api_key_env) = resolve_openai_decisions_sources(
                &endpoint,
                &p.api_key_file,
                &p.api_key_env,
                default_home,
            );
            let scope = quota_scope_key(kind, &endpoint, &api_key_file, &api_key_env);
            let guard = shared_guard_for_scope(shared_guards, scope, name, p.budget)?;
            let cfg = OpenAiDecisionsConfig {
                profile_name: name.into(),
                model: p
                    .model
                    .clone()
                    .unwrap_or_else(|| DEFAULT_OPENAI_DECISION_MODEL.into()),
                endpoint,
                api_key_file,
                api_key_env,
                prompt_cache_key: p.prompt_cache_key.clone(),
                timeout,
                budget: p.budget,
            };
            Ok(Arc::new(OpenAiDecisionsProvider::with_shared_budget(
                cfg, guard,
            )?))
        }
        ProviderKind::OpenaiCompat => {
            let base_url = p
                .endpoint
                .clone()
                .unwrap_or_else(|| "http://127.0.0.1:8000/v1".into());
            // Never auto-send OPENAI_API_KEY to loopback or custom unauthenticated endpoints;
            // only use explicit caller-specified credentials.
            let (api_key_file, api_key_env) = if p.api_key_file.is_some() || p.api_key_env.is_some()
            {
                (p.api_key_file.clone(), p.api_key_env.clone())
            } else if base_url.starts_with("https://api.openai.com/")
                && !is_loopback_endpoint(&base_url)
            {
                (None, Some("OPENAI_API_KEY".into()))
            } else {
                (None, None)
            };
            let scope = quota_scope_key(kind, &base_url, &api_key_file, &api_key_env);
            let guard = shared_guard_for_scope(shared_guards, scope, name, p.budget)?;
            let cfg = OpenAiCompatConfig {
                profile_name: name.into(),
                model: p
                    .model
                    .clone()
                    .unwrap_or_else(|| "local-decision-model".into()),
                base_url,
                api_key_file,
                api_key_env,
                supports_images: p.supports_images.unwrap_or(false),
                use_logprobs: p.use_logprobs.unwrap_or(false),
                max_output_tokens: p.max_output_tokens,
                timeout,
                budget: p.budget,
            };
            Ok(Arc::new(OpenAiCompatProvider::with_shared_budget(
                cfg, guard,
            )?))
        }
        ProviderKind::Fixture => Ok(Arc::new(FixtureProvider::new(name))),
    }
}
