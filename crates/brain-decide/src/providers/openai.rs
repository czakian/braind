//! OpenAI-compatible `/v1/chat/completions` adapter implementing the exact same
//! closed-set [`DecisionProvider`] batch contract for local models (`vLLM`,
//! `llama.cpp`) or alternative hosted endpoints (OpenRouter, OpenAI).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::budget::{BudgetGuard, BudgetLimits};
use crate::error::{DecideError, Result};
use crate::render::{estimate_request_tokens, render_blocks, RenderedPart};
use crate::types::{
    CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage, MediaSource, ProviderCapabilities, MAX_QUESTIONS_PER_BATCH,
};
use crate::DecisionProvider;

#[derive(Debug, Clone)]
pub struct OpenAiCompatConfig {
    pub profile_name: String,
    pub model: String,
    pub base_url: String,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub supports_images: bool,
    pub use_logprobs: bool,
    pub timeout: Duration,
    pub budget: BudgetLimits,
}

impl Default for OpenAiCompatConfig {
    fn default() -> Self {
        Self {
            profile_name: "openai".into(),
            model: "local-decision-model".into(),
            base_url: "http://127.0.0.1:8000/v1".into(),
            api_key_file: None,
            api_key_env: Some("OPENAI_API_KEY".into()),
            supports_images: false,
            use_logprobs: false,
            timeout: Duration::from_secs(60),
            budget: BudgetLimits::free_tier(),
        }
    }
}

pub struct OpenAiCompatProvider {
    cfg: OpenAiCompatConfig,
    client: reqwest::Client,
    budget: BudgetGuard,
}

impl OpenAiCompatProvider {
    pub fn new(cfg: OpenAiCompatConfig) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(cfg.timeout)
            .build()
            .map_err(|e| DecideError::Config(format!("failed to build HTTP client: {e}")))?;
        let budget = BudgetGuard::new(cfg.budget);
        Ok(Self {
            cfg,
            client,
            budget,
        })
    }

    fn optional_api_key(&self) -> Result<Option<String>> {
        if let Some(path) = &self.cfg.api_key_file {
            let expanded = expand_tilde(path);
            if expanded.exists() {
                let raw = std::fs::read_to_string(&expanded).map_err(|e| {
                    DecideError::MissingCredentials {
                        provider: self.cfg.profile_name.clone(),
                        detail: format!("cannot read {}: {e}", expanded.display()),
                    }
                })?;
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Ok(Some(trimmed.to_string()));
                }
            }
        }
        if let Some(env_name) = &self.cfg.api_key_env {
            if let Ok(v) = std::env::var(env_name) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Ok(Some(trimmed.to_string()));
                }
            }
        }
        Ok(None)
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

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    logprobs: Option<ChatLogprobs>,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatLogprobs {
    #[serde(default)]
    content: Vec<TokenLogprob>,
}

#[derive(Debug, Deserialize)]
struct TokenLogprob {
    logprob: f64,
}

#[derive(Debug, Deserialize)]
struct ChatUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}

fn build_system_prompt() -> &'static str {
    "You are a calibrated closed-set decision classifier. Evaluate every requested question \
     strictly against the provided evidence blocks. Return ONLY a single JSON object of the shape \
     {\"answers\": {\"<question_id>\": ...}} with no markdown fences and no extra commentary:\n\
     - For boolean questions: {\"probability\": <float in 0..1 for true>}\n\
     - For choice questions: {\"probabilities\": {\"<option_key>\": <non-negative float>, ...}}\n\
     - For rubric questions: {\"probabilities\": {\"0\": <float>, \"1\": <float>, ...}} over the 0-based level indices."
}

fn describe_questions(questions: &BTreeMap<String, DecisionQuestion>) -> String {
    let mut spec = serde_json::Map::new();
    for (qid, q) in questions {
        let entry = match q {
            DecisionQuestion::Boolean {
                instructions,
                true_description,
                false_description,
            } => json!({
                "type": "boolean",
                "instructions": instructions,
                "true_description": true_description,
                "false_description": false_description,
            }),
            DecisionQuestion::Choice {
                instructions,
                options,
            } => json!({
                "type": "choice",
                "instructions": instructions,
                "options": options,
            }),
            DecisionQuestion::Rubric {
                instructions,
                levels,
            } => {
                let indexed: IndexMap<String, &String> = levels
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (i.to_string(), s))
                    .collect();
                json!({
                    "type": "rubric",
                    "instructions": instructions,
                    "levels": indexed,
                })
            }
        };
        spec.insert(qid.clone(), entry);
    }
    serde_json::to_string_pretty(&Value::Object(spec)).unwrap_or_default()
}

fn strip_code_fences(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest).trim_start();
        if let Some(inner) = rest.strip_suffix("```") {
            return inner.trim();
        }
    }
    t
}

#[async_trait]
impl DecisionProvider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        &self.cfg.profile_name
    }

    fn model(&self) -> &str {
        &self.cfg.model
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: MAX_QUESTIONS_PER_BATCH,
            supports_images: self.cfg.supports_images,
            supports_documents: false,
            zero_output_tokens: false,
        }
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse> {
        request.validate()?;
        let render_format = request.render_format.unwrap_or_default();
        let parts = render_blocks(&request.blocks, render_format);

        for part in &parts {
            match part {
                RenderedPart::Document { .. } => {
                    return Err(DecideError::UnsupportedModality {
                        provider: self.cfg.profile_name.clone(),
                        modality: "document/pdf".into(),
                    });
                }
                RenderedPart::Image { .. } if !self.cfg.supports_images => {
                    return Err(DecideError::UnsupportedModality {
                        provider: self.cfg.profile_name.clone(),
                        modality: "image (enable supports_images = true on vision endpoints)"
                            .into(),
                    });
                }
                _ => {}
            }
        }

        let q_prompt = describe_questions(&request.questions);
        let est_tokens = estimate_request_tokens(&parts, q_prompt.len() + 512);
        let reservation = self.budget.reserve(est_tokens)?;

        let mut user_content: Vec<Value> = Vec::new();
        for part in &parts {
            match part {
                RenderedPart::Text(t) => user_content.push(json!({"type": "text", "text": t})),
                RenderedPart::Image { mime_type, source } => {
                    let url = match source {
                        MediaSource::Base64 { data } => {
                            format!("data:{mime_type};base64,{}", data.trim())
                        }
                        MediaSource::Uri { uri } => uri.trim().to_string(),
                    };
                    user_content.push(json!({
                        "type": "image_url",
                        "image_url": { "url": url }
                    }));
                }
                RenderedPart::Document { .. } => {}
            }
        }
        user_content.push(json!({
            "type": "text",
            "text": format!("QUESTIONS TO EVALUATE:\n{q_prompt}")
        }));

        let user_msg_content = if !self.cfg.supports_images && user_content.iter().all(|c| c["type"] == "text") {
            let joined = user_content
                .iter()
                .filter_map(|c| c["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            Value::String(joined)
        } else {
            Value::Array(user_content)
        };

        let mut body = json!({
            "model": self.cfg.model,
            "temperature": 0.0,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": build_system_prompt() },
                { "role": "user", "content": user_msg_content }
            ]
        });
        if self.cfg.use_logprobs {
            body["logprobs"] = json!(true);
        }

        let endpoint = format!("{}/chat/completions", self.cfg.base_url.trim_end_matches('/'));
        let mut req_builder = self.client.post(&endpoint).json(&body);
        if let Some(key) = self.optional_api_key()? {
            req_builder = req_builder.bearer_auth(key);
        }

        let started = Instant::now();
        let resp = req_builder.send().await.map_err(|e| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: e.to_string(),
        })?;
        let latency_ms = started.elapsed().as_millis() as u64;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: e.to_string(),
        })?;

        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if status.as_u16() == 402 || status.as_u16() == 429 {
                return Err(DecideError::QuotaOrBilling {
                    provider: self.cfg.profile_name.clone(),
                    status: status.as_u16(),
                    message: text,
                });
            }
            return Err(DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("HTTP {}: {}", status.as_u16(), text),
            });
        }

        let parsed: ChatCompletionResponse =
            serde_json::from_slice(&bytes).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("invalid chat completion JSON: {e}"),
            })?;
        let first = parsed
            .choices
            .first()
            .ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: "chat completion returned zero choices".into(),
            })?;
        let content = first
            .message
            .content
            .as_deref()
            .ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: "chat completion returned empty message content".into(),
            })?;

        let logprob_scale = first.logprobs.as_ref().and_then(|lp| {
            if lp.content.is_empty() {
                None
            } else {
                let mean_lp =
                    lp.content.iter().map(|t| t.logprob).sum::<f64>() / (lp.content.len() as f64);
                Some(mean_lp.exp().clamp(0.0, 1.0))
            }
        });

        let payload: Value =
            serde_json::from_str(strip_code_fences(content)).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("model did not emit valid JSON object: {e}"),
            })?;
        let ans_map = payload
            .get("answers")
            .and_then(Value::as_object)
            .unwrap_or_else(|| payload.as_object().expect("checked json object"));

        let input_tokens = parsed
            .usage
            .as_ref()
            .map(|u| u.prompt_tokens)
            .unwrap_or(est_tokens);
        let output_tokens = parsed
            .usage
            .as_ref()
            .map(|u| u.completion_tokens)
            .unwrap_or(0);
        reservation.commit_actual(input_tokens.saturating_add(output_tokens));

        let mut answers = BTreeMap::new();
        for (qid, q) in &request.questions {
            let entry = ans_map.get(qid).ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("model output missing answer for question {qid:?}"),
            })?;
            let converted = decode_compat_answer(&self.cfg.profile_name, qid, q, entry, logprob_scale)?;
            answers.insert(qid.clone(), converted);
        }

        let calibration = if logprob_scale.is_some() {
            CalibrationKind::OpenAiLogprobs
        } else {
            CalibrationKind::OpenAiStructuredJson
        };

        Ok(DecisionResponse {
            provider: self.cfg.profile_name.clone(),
            model: self.cfg.model.clone(),
            calibration,
            render_format,
            input_digest: request.input_digest(),
            answers,
            usage: DecisionUsage {
                input_tokens,
                output_tokens,
                latency_ms,
            },
        })
    }
}

fn adjust_conf(raw_conf: f64, logprob_scale: Option<f64>) -> f64 {
    match logprob_scale {
        Some(lp) => (0.7 * raw_conf + 0.3 * lp).clamp(0.0, 1.0),
        None => raw_conf.clamp(0.0, 1.0),
    }
}

fn decode_compat_answer(
    provider: &str,
    qid: &str,
    q: &DecisionQuestion,
    entry: &Value,
    logprob_scale: Option<f64>,
) -> Result<DecisionAnswer> {
    match q {
        DecisionQuestion::Boolean { .. } => {
            let p = entry
                .get("probability")
                .or_else(|| entry.get("noul"))
                .and_then(Value::as_f64)
                .or_else(|| entry.as_f64())
                .ok_or_else(|| DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("question {qid:?}: expected numeric probability"),
                })?
                .clamp(0.0, 1.0);
            let raw_conf = p.max(1.0 - p);
            Ok(DecisionAnswer::Boolean {
                probability: p,
                answer: p >= 0.5,
                confidence: adjust_conf(raw_conf, logprob_scale),
            })
        }
        DecisionQuestion::Choice { options, .. } => {
            let raw_probs = entry
                .get("probabilities")
                .and_then(Value::as_object)
                .ok_or_else(|| DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("question {qid:?}: expected probabilities object"),
                })?;
            let mut probs = BTreeMap::new();
            let mut sum = 0.0f64;
            for k in options.keys() {
                let v = raw_probs
                    .get(k)
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .max(0.0);
                probs.insert(k.clone(), v);
                sum += v;
            }
            if sum <= 0.0 {
                let unif = 1.0 / (options.len() as f64);
                for v in probs.values_mut() {
                    *v = unif;
                }
            } else {
                for v in probs.values_mut() {
                    *v /= sum;
                }
            }
            let (selected, p_max) = probs
                .iter()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(k, v)| (k.clone(), *v))
                .unwrap();
            Ok(DecisionAnswer::Choice {
                selected,
                probabilities: probs,
                confidence: adjust_conf(p_max, logprob_scale),
            })
        }
        DecisionQuestion::Rubric { levels, .. } => {
            let raw_probs = entry
                .get("probabilities")
                .and_then(Value::as_object)
                .ok_or_else(|| DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("question {qid:?}: expected probabilities object"),
                })?;
            let mut probs = BTreeMap::new();
            let mut legend = BTreeMap::new();
            let mut sum = 0.0f64;
            for (i, desc) in levels.iter().enumerate() {
                let key = i.to_string();
                let v = raw_probs
                    .get(&key)
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .max(0.0);
                probs.insert(key.clone(), v);
                legend.insert(key, desc.clone());
                sum += v;
            }
            if sum <= 0.0 {
                let unif = 1.0 / (levels.len() as f64);
                for v in probs.values_mut() {
                    *v = unif;
                }
            } else {
                for v in probs.values_mut() {
                    *v /= sum;
                }
            }
            let mut expected = 0.0f64;
            let mut top_level = 0usize;
            let mut p_max = -1.0f64;
            for (i, (_, p)) in probs.iter().enumerate() {
                expected += (i as f64) * (*p);
                if *p > p_max {
                    p_max = *p;
                    top_level = i;
                }
            }
            let denom = (levels.len().saturating_sub(1)).max(1) as f64;
            // Spread-aware confidence: 1 - normalized standard deviation around expected_score.
            let variance: f64 = probs
                .iter()
                .enumerate()
                .map(|(i, (_, p))| {
                    let d = (i as f64) - expected;
                    (*p) * d * d
                })
                .sum();
            let max_sd = 0.5 * denom;
            let spread_conf = (1.0 - (variance.sqrt() / max_sd)).clamp(0.0, 1.0).max(p_max);
            Ok(DecisionAnswer::Rubric {
                expected_score: expected,
                normalized_score: (expected / denom).clamp(0.0, 1.0),
                top_level,
                probabilities: probs,
                legend,
                confidence: adjust_conf(spread_conf, logprob_scale),
            })
        }
    }
}
