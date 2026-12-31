//! Native OpenAI Decisions API provider (`gpt-6-luna`, `POST /v1/decisions`).
//!
//! Wire schema verified against the official OpenAI Decisions API guide and
//! create-method reference (`developers.openai.com/api/docs/guides/decisions.md`
//! and `developers.openai.com/api/reference/resources/decisions/methods/create.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::budget::{BudgetGuard, BudgetLimits, OwnedBudgetReservation};
use crate::error::{DecideError, Result};
use crate::providers::fixture::validate_answers_for_request;
use crate::providers::gemini::{
    read_secret_file, sanitize_error_text, validate_header_value, validate_http_endpoint,
};
use crate::render::{estimate_openai_request_tokens, render_blocks_openai, OpenAiRenderedPart};
use crate::types::{
    validate_json_block_data, CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest,
    DecisionResponse, DecisionUsage, MediaSource, ProviderCapabilities, RenderFormat,
};
use crate::DecisionProvider;

pub const DEFAULT_OPENAI_DECISIONS_ENDPOINT: &str = "https://api.openai.com/v1/decisions";
pub const DEFAULT_OPENAI_DECISION_MODEL: &str = "gpt-6-luna";
pub const MAX_OPENAI_DECISIONS_QUESTIONS: usize = 400;
pub const MAX_OPENAI_SCORE_LEVELS: usize = 10;
pub const MAX_PROMPT_CACHE_KEY_LEN: usize = 64;
pub const MAX_OPENAI_CONTENT_PARTS: usize = 16_384;

const PROB_SUM_TOLERANCE: f64 = 0.02;
const CHOICE_MAX_TOLERANCE: f64 = 1e-3;
const SCORE_CONSISTENCY_TOLERANCE: f64 = 0.05;

#[derive(Debug, Clone)]
pub struct OpenAiDecisionsConfig {
    pub profile_name: String,
    pub model: String,
    pub endpoint: String,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub prompt_cache_key: Option<String>,
    pub timeout: Duration,
    pub budget: BudgetLimits,
}

pub(crate) fn is_default_openai_decisions_endpoint(endpoint: &str) -> bool {
    endpoint.starts_with("https://api.openai.com/")
}

pub(crate) fn default_openai_key_file(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|h| h.join("openai_api_key")).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".braind/openai_api_key"))
    })
}

/// Centralized credential resolution matching `gemini.rs`: implicit defaults
/// apply ONLY to the official OpenAI endpoint when neither `api_key_file` nor
/// `api_key_env` is explicitly set.
pub(crate) fn resolve_openai_decisions_sources(
    endpoint: &str,
    api_key_file: &Option<PathBuf>,
    api_key_env: &Option<String>,
    default_home: Option<&Path>,
) -> (Option<PathBuf>, Option<String>) {
    if api_key_file.is_some() || api_key_env.is_some() {
        (api_key_file.clone(), api_key_env.clone())
    } else if is_default_openai_decisions_endpoint(endpoint) {
        (
            default_openai_key_file(default_home),
            Some("OPENAI_API_KEY".into()),
        )
    } else {
        (None, None)
    }
}

impl Default for OpenAiDecisionsConfig {
    fn default() -> Self {
        Self {
            profile_name: "openai".into(),
            model: DEFAULT_OPENAI_DECISION_MODEL.into(),
            endpoint: DEFAULT_OPENAI_DECISIONS_ENDPOINT.into(),
            api_key_file: None,
            api_key_env: None,
            prompt_cache_key: None,
            timeout: Duration::from_secs(30),
            budget: BudgetLimits::unbounded(),
        }
    }
}

pub struct OpenAiDecisionsProvider {
    cfg: OpenAiDecisionsConfig,
    client: reqwest::Client,
    budget: Arc<BudgetGuard>,
}

impl OpenAiDecisionsProvider {
    pub fn new(cfg: OpenAiDecisionsConfig) -> Result<Self> {
        let budget = Arc::new(BudgetGuard::new(cfg.budget));
        Self::with_shared_budget(cfg, budget)
    }

    pub fn with_shared_budget(
        cfg: OpenAiDecisionsConfig,
        budget: Arc<BudgetGuard>,
    ) -> Result<Self> {
        if let Some(key) = &cfg.prompt_cache_key {
            if key.is_empty() || key.len() > MAX_PROMPT_CACHE_KEY_LEN {
                return Err(DecideError::Config(format!(
                    "provider {:?}: prompt_cache_key length must be 1..={MAX_PROMPT_CACHE_KEY_LEN} bytes, got {}",
                    cfg.profile_name,
                    key.len()
                )));
            }
        }
        if budget.limits() != cfg.budget {
            return Err(DecideError::Config(format!(
                "provider {:?} budget limits ({:?}) do not match shared guard limits ({:?})",
                cfg.profile_name,
                cfg.budget,
                budget.limits()
            )));
        }
        let client = reqwest::Client::builder()
            .timeout(cfg.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| DecideError::Config(format!("failed to build HTTP client: {e}")))?;
        Ok(Self {
            cfg,
            client,
            budget,
        })
    }

    pub fn budget_guard(&self) -> &BudgetGuard {
        &self.budget
    }

    pub fn budget_arc(&self) -> Arc<BudgetGuard> {
        Arc::clone(&self.budget)
    }

    fn resolve_api_key(&self) -> Result<String> {
        let (key_file, key_env) = resolve_openai_decisions_sources(
            &self.cfg.endpoint,
            &self.cfg.api_key_file,
            &self.cfg.api_key_env,
            None,
        );
        if let Some(path) = &key_file {
            let expanded = expand_tilde(path);
            if let Some(key) = read_secret_file(&self.cfg.profile_name, &expanded)? {
                return Ok(key);
            }
        }
        if let Some(env_name) = &key_env {
            if let Ok(val) = std::env::var(env_name) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Ok(trimmed.to_string());
                }
            }
        }
        Err(DecideError::MissingCredentials {
            provider: self.cfg.profile_name.clone(),
            detail: format!(
                "no OpenAI API key configured (checked key_file={key_file:?}, key_env={key_env:?}); \
                 live OpenAI Decisions (gpt-6-luna) calls require either ~/.braind/openai_api_key \
                 (chmod 600) or OPENAI_API_KEY, or configure a local openai_compat model under \
                 [decide.providers.<name>] in ~/.braind/config.toml (profile = \"fixture\" is \
                 deterministic offline test data only, not real inference)"
            ),
        })
    }

    fn validate_request_and_parts(
        &self,
        request: &DecisionRequest,
    ) -> Result<Vec<OpenAiRenderedPart>> {
        request.validate()?;
        if request.questions.len() > MAX_OPENAI_DECISIONS_QUESTIONS {
            return Err(DecideError::InvalidRequest(format!(
                "provider {:?} supports at most {MAX_OPENAI_DECISIONS_QUESTIONS} questions per request, got {}",
                self.cfg.profile_name,
                request.questions.len()
            )));
        }
        for (qid, q) in &request.questions {
            if let DecisionQuestion::Rubric { levels, .. } = q {
                if levels.len() > MAX_OPENAI_SCORE_LEVELS {
                    return Err(DecideError::InvalidRequest(format!(
                        "provider {:?} question {qid:?} (rubric): OpenAI Decisions supports 2..={MAX_OPENAI_SCORE_LEVELS} levels, got {}",
                        self.cfg.profile_name,
                        levels.len()
                    )));
                }
            }
        }
        let render_format = request.render_format.unwrap_or_default();
        let parts = render_blocks_openai(&request.blocks, render_format);
        if parts.len() > MAX_OPENAI_CONTENT_PARTS {
            return Err(DecideError::InvalidRequest(format!(
                "provider {:?}: OpenAI Decisions supports at most {MAX_OPENAI_CONTENT_PARTS} rendered content parts per user message, got {}",
                self.cfg.profile_name,
                parts.len()
            )));
        }
        for part in &parts {
            match part {
                OpenAiRenderedPart::Document { .. } => {
                    return Err(DecideError::UnsupportedModality {
                        provider: self.cfg.profile_name.clone(),
                        modality: "document/pdf".into(),
                    });
                }
                OpenAiRenderedPart::Json(val) => {
                    validate_json_block_data(val)?;
                }
                OpenAiRenderedPart::Image { source, .. } => {
                    if let MediaSource::Uri { uri } = source {
                        let u = uri.trim();
                        if !(u.starts_with("https://")
                            || u.starts_with("http://")
                            || u.starts_with("data:"))
                        {
                            return Err(DecideError::InvalidRequest(format!(
                                "provider {:?}: OpenAI Decisions image_url must be http(s):// or data:, got {u:?}",
                                self.cfg.profile_name
                            )));
                        }
                    }
                }
                OpenAiRenderedPart::Text(_) => {}
            }
        }
        Ok(parts)
    }

    fn prepare_local(
        &self,
        request: &DecisionRequest,
    ) -> Result<(String, RenderFormat, Value, u64)> {
        let render_format = request.render_format.unwrap_or_default();
        let parts = self.validate_request_and_parts(request)?;
        validate_http_endpoint(&self.cfg.profile_name, &self.cfg.endpoint)?;
        let api_key = self.resolve_api_key()?;
        validate_header_value(
            &self.cfg.profile_name,
            "Authorization",
            &format!("Bearer {api_key}"),
        )?;
        let (wire_req, q_bytes) = build_wire_request(&self.cfg, &parts, &request.questions);
        let est_tokens = estimate_openai_request_tokens(&parts, q_bytes, 0);
        Ok((api_key, render_format, wire_req, est_tokens))
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    path.to_path_buf()
}

fn split_rubric_level(raw: &str) -> Value {
    for sep in [" — ", ": "] {
        if let Some((label, desc)) = raw.split_once(sep) {
            let l = label.trim();
            let d = desc.trim();
            if !l.is_empty() && !d.is_empty() {
                return json!({
                    "label": l,
                    "description": d,
                });
            }
        }
    }
    json!({ "label": raw })
}

fn build_wire_request(
    cfg: &OpenAiDecisionsConfig,
    parts: &[OpenAiRenderedPart],
    questions: &BTreeMap<String, DecisionQuestion>,
) -> (Value, usize) {
    let mut content: Vec<Value> = Vec::with_capacity(parts.len());
    for part in parts {
        match part {
            OpenAiRenderedPart::Text(text) => {
                content.push(json!({
                    "type": "input_text",
                    "text": text,
                }));
            }
            OpenAiRenderedPart::Json(data) => {
                content.push(json!({
                    "type": "input_json",
                    "data": data,
                }));
            }
            OpenAiRenderedPart::Image { mime_type, source } => {
                let image_url = match source {
                    MediaSource::Base64 { data } => {
                        format!("data:{mime_type};base64,{}", data.trim())
                    }
                    MediaSource::Uri { uri } => uri.trim().to_string(),
                };
                content.push(json!({
                    "type": "input_image",
                    "image_url": image_url,
                }));
            }
            OpenAiRenderedPart::Document { .. } => {}
        }
    }

    let mut q_bytes = 0usize;
    let mut wire_questions: Vec<Value> = Vec::with_capacity(questions.len());
    for (qid, q) in questions {
        let entry = match q {
            DecisionQuestion::Boolean {
                instructions,
                true_description,
                false_description,
            } => {
                let mut combined = instructions.clone();
                if let Some(td) = true_description.as_deref().filter(|s| !s.trim().is_empty()) {
                    combined.push_str(&format!("\nTrue condition: {}", td.trim()));
                }
                if let Some(fd) = false_description.as_deref().filter(|s| !s.trim().is_empty()) {
                    combined.push_str(&format!("\nFalse condition: {}", fd.trim()));
                }
                q_bytes += combined.len() + qid.len();
                json!({
                    "type": "predicate",
                    "name": qid,
                    "instructions": combined,
                })
            }
            DecisionQuestion::Choice {
                instructions,
                options,
            } => {
                let choices: Vec<Value> = options
                    .iter()
                    .map(|(k, v)| {
                        q_bytes += k.len() + v.len();
                        if v.trim().is_empty() {
                            json!({ "value": k })
                        } else {
                            json!({ "value": k, "description": v })
                        }
                    })
                    .collect();
                q_bytes += instructions.len() + qid.len();
                json!({
                    "type": "choice",
                    "name": qid,
                    "instructions": instructions,
                    "choices": choices,
                })
            }
            DecisionQuestion::Rubric {
                instructions,
                levels,
            } => {
                let wire_levels: Vec<Value> = levels
                    .iter()
                    .map(|lvl| {
                        q_bytes += lvl.len();
                        split_rubric_level(lvl)
                    })
                    .collect();
                q_bytes += instructions.len() + qid.len();
                json!({
                    "type": "score",
                    "name": qid,
                    "instructions": instructions,
                    "levels": wire_levels,
                })
            }
        };
        wire_questions.push(entry);
    }

    let mut body = json!({
        "model": cfg.model,
        "input": [{
            "role": "user",
            "content": content,
        }],
        "questions": wire_questions,
    });
    if let Some(cache_key) = &cfg.prompt_cache_key {
        body["prompt_cache_key"] = json!(cache_key);
    }
    (body, q_bytes)
}

#[derive(Debug, Deserialize)]
struct WireEnvelope {
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    answers: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct WireUsageDetails {
    #[serde(default)]
    #[allow(dead_code)]
    cached_tokens: u64,
    #[serde(default)]
    #[allow(dead_code)]
    cache_write_tokens: u64,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    input_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    #[serde(default)]
    #[allow(dead_code)]
    input_tokens_details: Option<WireUsageDetails>,
}

fn require_unit_prob(
    provider: &str,
    qid: &str,
    label: &str,
    p: f64,
    secret: &str,
) -> Result<f64> {
    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
        let safe_label = sanitize_error_text(label, Some(secret));
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("question {qid:?}: {safe_label} must be finite in [0, 1], got {p}"),
        });
    }
    Ok(p)
}

fn validate_response_model(
    provider: &str,
    raw: Option<&str>,
    fallback: &str,
    api_key: &str,
) -> Result<String> {
    let Some(m) = raw else {
        return Ok(fallback.to_string());
    };
    let valid_chars = m
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'));
    if m.is_empty() || m.len() > 64 || (!api_key.is_empty() && m.contains(api_key)) || !valid_chars
    {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: "response contained invalid model identifier".into(),
        });
    }
    Ok(m.to_string())
}

impl OpenAiDecisionsProvider {
    async fn execute_prepared(
        &self,
        request: &DecisionRequest,
        api_key: String,
        render_format: RenderFormat,
        wire_req: Value,
        reservation: OwnedBudgetReservation,
    ) -> Result<DecisionResponse> {
        let started = Instant::now();
        let resp = self
            .client
            .post(&self.cfg.endpoint)
            .bearer_auth(&api_key)
            .json(&wire_req)
            .send()
            .await
            .map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: sanitize_error_text(&e.without_url().to_string(), Some(&api_key)),
            })?;
        let latency_ms = started.elapsed().as_millis() as u64;
        let status = resp.status();
        let body_bytes = resp.bytes().await.map_err(|e| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: format!(
                "reading response body: {}",
                sanitize_error_text(&e.without_url().to_string(), Some(&api_key))
            ),
        })?;

        if !status.is_success() {
            let text = sanitize_error_text(&String::from_utf8_lossy(&body_bytes), Some(&api_key));
            return Err(match status.as_u16() {
                401 | 403 => DecideError::MissingCredentials {
                    provider: self.cfg.profile_name.clone(),
                    detail: format!("HTTP {}: {text}", status.as_u16()),
                },
                402 | 429 => DecideError::QuotaOrBilling {
                    provider: self.cfg.profile_name.clone(),
                    status: status.as_u16(),
                    message: text,
                },
                code => DecideError::ProviderWire {
                    provider: self.cfg.profile_name.clone(),
                    detail: format!("HTTP {code}: {text}"),
                },
            });
        }

        let envelope: WireEnvelope =
            serde_json::from_slice(&body_bytes).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid response JSON: {}",
                    sanitize_error_text(&e.to_string(), Some(&api_key))
                ),
            })?;

        // Reconcile usable token counts BEFORE strictly validating usage details,
        // `answers`, or `model` (matching gemini.rs and openai.rs).
        // cached_tokens and cache_write_tokens are already included in input_tokens.
        let usage_val = envelope.usage.ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "response omitted `usage`".into(),
        })?;
        let usage_obj = usage_val.as_object().ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "usage must be a JSON object".into(),
        })?;
        let u_in = usage_obj.get("input_tokens").and_then(Value::as_u64);
        let u_out = usage_obj.get("output_tokens").and_then(Value::as_u64);
        let u_tot = usage_obj.get("total_tokens").and_then(Value::as_u64);
        if u_in.is_some() || u_out.is_some() || u_tot.is_some() {
            let comp = u_in.unwrap_or(0).saturating_add(u_out.unwrap_or(0));
            reservation.commit_actual(comp.max(u_tot.unwrap_or(0)));
        }
        let u: WireUsage =
            serde_json::from_value(usage_val).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid usage object: {}",
                    sanitize_error_text(&e.to_string(), Some(&api_key))
                ),
            })?;
        if u.total_tokens < u.input_tokens {
            return Err(DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "usage total_tokens ({}) < input_tokens ({})",
                    u.total_tokens, u.input_tokens
                ),
            });
        }

        let answers_val = envelope.answers.ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "response omitted `answers`".into(),
        })?;
        let wire_answers: Vec<Value> =
            serde_json::from_value(answers_val).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid answers array: {}",
                    sanitize_error_text(&e.to_string(), Some(&api_key))
                ),
            })?;

        if wire_answers.len() != request.questions.len() {
            return Err(DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "expected {} answers, got {}",
                    request.questions.len(),
                    wire_answers.len()
                ),
            });
        }

        let prov = self.cfg.profile_name.as_str();
        let mut answers = BTreeMap::new();
        for ((qid, q), raw_ans) in request.questions.iter().zip(wire_answers.iter()) {
            let obj = raw_ans.as_object().ok_or_else(|| DecideError::ProviderWire {
                provider: prov.into(),
                detail: format!("answer for {qid:?} must be a JSON object"),
            })?;
            let ans_name = obj.get("name").and_then(Value::as_str);
            if ans_name != Some(qid.as_str()) {
                let safe_name = ans_name
                    .map(|s| sanitize_error_text(s, Some(&api_key)))
                    .unwrap_or_else(|| "<missing>".into());
                return Err(DecideError::ProviderWire {
                    provider: prov.into(),
                    detail: format!(
                        "answer name mismatch at {qid:?}: expected {qid:?}, got {safe_name:?}"
                    ),
                });
            }
            let ans_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
            if ans_type == "refusal" {
                return Err(DecideError::ModelRefusal {
                    provider: prov.into(),
                    question: qid.clone(),
                });
            }
            let safe_type = sanitize_error_text(ans_type, Some(&api_key));
            let parsed = match q {
                DecisionQuestion::Boolean { .. } => {
                    if ans_type != "predicate" {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: expected answer type \"predicate\", got {safe_type:?}"
                            ),
                        });
                    }
                    let prob = obj
                        .get("probability")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: missing numeric probability"),
                        })?;
                    let probability = require_unit_prob(prov, qid, "probability", prob, &api_key)?;
                    let confidence = probability.max(1.0 - probability);
                    DecisionAnswer::Boolean {
                        probability,
                        answer: probability >= 0.5,
                        confidence,
                    }
                }
                DecisionQuestion::Choice { options, .. } => {
                    if ans_type != "choice" {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: expected answer type \"choice\", got {safe_type:?}"
                            ),
                        });
                    }
                    let selected = obj
                        .get("choice")
                        .and_then(Value::as_str)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: missing string choice"),
                        })?
                        .to_string();
                    if !options.contains_key(&selected) {
                        let safe_sel = sanitize_error_text(&selected, Some(&api_key));
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: unknown selected choice {safe_sel:?}"),
                        });
                    }
                    let conf = obj
                        .get("confidence")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: missing numeric confidence"),
                        })?;
                    let confidence = require_unit_prob(prov, qid, "confidence", conf, &api_key)?;
                    let probs_arr = obj
                        .get("probabilities")
                        .and_then(Value::as_array)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: probabilities must be an array"),
                        })?;
                    let mut probabilities = BTreeMap::new();
                    let mut seen = BTreeSet::new();
                    let mut sum = 0.0f64;
                    let mut max_p = -1.0f64;
                    for entry in probs_arr {
                        let e_obj = entry.as_object().ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: probability entry must be object"),
                        })?;
                        let val = e_obj
                            .get("value")
                            .and_then(Value::as_str)
                            .ok_or_else(|| DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: probability entry missing string value"
                                ),
                            })?;
                        let safe_val = sanitize_error_text(val, Some(&api_key));
                        if !options.contains_key(val) || !seen.insert(val.to_string()) {
                            return Err(DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: invalid or duplicate choice probability key {safe_val:?}"
                                ),
                            });
                        }
                        let p = e_obj
                            .get("probability")
                            .and_then(Value::as_f64)
                            .ok_or_else(|| DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: missing probability for {safe_val:?}"
                                ),
                            })?;
                        let p = require_unit_prob(prov, qid, val, p, &api_key)?;
                        sum += p;
                        if p > max_p {
                            max_p = p;
                        }
                        probabilities.insert(val.to_string(), p);
                    }
                    if probabilities.len() != options.len() {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: expected {} choice probabilities, got {}",
                                options.len(),
                                probabilities.len()
                            ),
                        });
                    }
                    if (sum - 1.0).abs() > PROB_SUM_TOLERANCE || sum <= 0.0 {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: choice probabilities sum to {sum}, expected ~1.0"
                            ),
                        });
                    }
                    for p in probabilities.values_mut() {
                        *p /= sum;
                    }
                    let norm_max_p = max_p / sum;
                    let sel_p = probabilities[&selected];
                    if sel_p + CHOICE_MAX_TOLERANCE < norm_max_p {
                        let safe_sel = sanitize_error_text(&selected, Some(&api_key));
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: selected {safe_sel:?} ({sel_p}) trails max probability ({norm_max_p})"
                            ),
                        });
                    }
                    DecisionAnswer::Choice {
                        selected,
                        probabilities,
                        confidence,
                    }
                }
                DecisionQuestion::Rubric { levels, .. } => {
                    if ans_type != "score" {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: expected answer type \"score\", got {safe_type:?}"
                            ),
                        });
                    }
                    let reported_score = obj
                        .get("score")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: missing numeric score"),
                        })?;
                    let conf = obj
                        .get("confidence")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: missing numeric confidence"),
                        })?;
                    let confidence = require_unit_prob(prov, qid, "confidence", conf, &api_key)?;
                    let probs_arr = obj
                        .get("probabilities")
                        .and_then(Value::as_array)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: probabilities must be an array"),
                        })?;
                    let mut probabilities = BTreeMap::new();
                    let mut legend = BTreeMap::new();
                    let mut seen_idx = BTreeSet::new();
                    let mut sum = 0.0f64;
                    let mut expected_score = 0.0f64;
                    let mut top_level = 0usize;
                    let mut top_p = -1.0f64;
                    for entry in probs_arr {
                        let e_obj = entry.as_object().ok_or_else(|| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: score entry must be object"),
                        })?;
                        let idx_u64 = e_obj
                            .get("value")
                            .and_then(Value::as_u64)
                            .ok_or_else(|| DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: score entry missing non-negative integer value"
                                ),
                            })?;
                        let idx = usize::try_from(idx_u64).map_err(|_| DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!("question {qid:?}: score index overflow {idx_u64}"),
                        })?;
                        if idx >= levels.len() || !seen_idx.insert(idx) {
                            return Err(DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: invalid or duplicate score level index {idx}"
                                ),
                            });
                        }
                        let p = e_obj
                            .get("probability")
                            .and_then(Value::as_f64)
                            .ok_or_else(|| DecideError::ProviderWire {
                                provider: prov.into(),
                                detail: format!(
                                    "question {qid:?}: missing probability at level {idx}"
                                ),
                            })?;
                        let p = require_unit_prob(prov, qid, &idx.to_string(), p, &api_key)?;
                        sum += p;
                        expected_score += (idx as f64) * p;
                        if p > top_p {
                            top_p = p;
                            top_level = idx;
                        }
                        probabilities.insert(idx.to_string(), p);
                    }
                    if probabilities.len() != levels.len() {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: expected {} score probabilities, got {}",
                                levels.len(),
                                probabilities.len()
                            ),
                        });
                    }
                    if (sum - 1.0).abs() > PROB_SUM_TOLERANCE || sum <= 0.0 {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: score probabilities sum to {sum}, expected ~1.0"
                            ),
                        });
                    }
                    let norm_expected_score = expected_score / sum;
                    if !reported_score.is_finite()
                        || ((reported_score - expected_score).abs() > SCORE_CONSISTENCY_TOLERANCE
                            && (reported_score - norm_expected_score).abs()
                                > SCORE_CONSISTENCY_TOLERANCE)
                    {
                        return Err(DecideError::ProviderWire {
                            provider: prov.into(),
                            detail: format!(
                                "question {qid:?}: reported score {reported_score} inconsistent with weighted average {norm_expected_score}"
                            ),
                        });
                    }
                    for p in probabilities.values_mut() {
                        *p /= sum;
                    }
                    for (idx, desc) in levels.iter().enumerate() {
                        legend.insert(idx.to_string(), desc.clone());
                    }
                    let denom = (levels.len() - 1) as f64;
                    let normalized_score = (norm_expected_score / denom).clamp(0.0, 1.0);
                    DecisionAnswer::Rubric {
                        expected_score: norm_expected_score,
                        normalized_score,
                        top_level,
                        probabilities,
                        legend,
                        confidence,
                    }
                }
            };
            answers.insert(qid.clone(), parsed);
        }

        let raw_model = match &envelope.model {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err(DecideError::ProviderWire {
                    provider: prov.into(),
                    detail: "response contained invalid model identifier".into(),
                });
            }
        };
        let model = validate_response_model(prov, raw_model, &self.cfg.model, &api_key)?;
        validate_answers_for_request(prov, request, &answers)?;
        Ok(DecisionResponse {
            provider: self.cfg.profile_name.clone(),
            model,
            calibration: CalibrationKind::NativeDecisionApi,
            render_format,
            input_digest: request.input_digest(),
            answers,
            usage: DecisionUsage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                latency_ms,
            },
        })
    }
}

#[async_trait]
impl DecisionProvider for OpenAiDecisionsProvider {
    fn name(&self) -> &str {
        &self.cfg.profile_name
    }

    fn model(&self) -> &str {
        &self.cfg.model
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.cfg.endpoint)
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: MAX_OPENAI_DECISIONS_QUESTIONS,
            supports_images: true,
            supports_documents: false,
            zero_output_tokens: true,
        }
    }

    fn preflight(&self, request: &DecisionRequest) -> Result<()> {
        let _ = self.prepare_local(request)?;
        Ok(())
    }

    fn prepare(self: Arc<Self>, request: &DecisionRequest) -> Result<crate::PreparedDecision> {
        let (api_key, render_format, wire_req, est_tokens) = self.prepare_local(request)?;
        let reservation = self.budget.reserve_owned(est_tokens)?;
        let req = request.clone();
        Ok(crate::PreparedDecision::new(Some(reservation), move |res| {
            Box::pin(async move {
                self.execute_prepared(
                    &req,
                    api_key,
                    render_format,
                    wire_req,
                    res.expect("openai_decisions prepared reservation"),
                )
                .await
            })
        }))
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse> {
        let (api_key, render_format, wire_req, est_tokens) = self.prepare_local(request)?;
        let reservation = self.budget.reserve_owned(est_tokens)?;
        self.execute_prepared(request, api_key, render_format, wire_req, reservation)
            .await
    }
}
