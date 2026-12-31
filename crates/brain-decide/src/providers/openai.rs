//! OpenAI-compatible `/v1/chat/completions` adapter implementing the exact same
//! closed-set [`DecisionProvider`] batch contract for local models (`vLLM`,
//! `llama.cpp`) or alternative hosted endpoints (OpenRouter, OpenAI).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};

use crate::budget::{BudgetGuard, BudgetLimits, OwnedBudgetReservation};
use crate::error::{DecideError, Result};
use crate::providers::gemini::{
    read_secret_file, sanitize_error_text, validate_header_value, validate_http_endpoint,
};
use crate::render::{estimate_request_tokens, render_blocks, RenderedPart};
use crate::types::{
    CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage, MediaSource, ProviderCapabilities, MAX_QUESTIONS_PER_BATCH,
};
use crate::DecisionProvider;

/// Smallest output-token limit derived for a batch when none is configured.
pub const DEFAULT_OPENAI_MAX_OUTPUT_TOKENS: u64 = 1024;

#[derive(Debug, Clone)]
pub struct OpenAiCompatConfig {
    pub profile_name: String,
    pub model: String,
    /// API base (`http://host:port/v1`) or the full `/chat/completions` URL.
    pub base_url: String,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub supports_images: bool,
    /// Request token logprobs and cap each answer's confidence by the
    /// probability of the tokens spelling the number that decided it.
    pub use_logprobs: bool,
    /// `max_tokens` sent with each request; `None` derives it from the batch.
    pub max_output_tokens: Option<u64>,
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
            api_key_env: None,
            supports_images: false,
            use_logprobs: false,
            max_output_tokens: None,
            timeout: Duration::from_secs(60),
            budget: BudgetLimits::unbounded(),
        }
    }
}

pub struct OpenAiCompatProvider {
    cfg: OpenAiCompatConfig,
    endpoint: String,
    client: reqwest::Client,
    budget: Arc<BudgetGuard>,
}

struct PreparedCompat {
    endpoint: String,
    api_key: Option<String>,
    render_format: crate::types::RenderFormat,
    parts: Vec<RenderedPart>,
    q_prompt: String,
    max_out: u64,
    est_tokens: u64,
}

impl OpenAiCompatProvider {
    pub fn new(cfg: OpenAiCompatConfig) -> Result<Self> {
        let budget = Arc::new(BudgetGuard::new(cfg.budget));
        Self::with_shared_budget(cfg, budget)
    }

    pub fn with_shared_budget(cfg: OpenAiCompatConfig, budget: Arc<BudgetGuard>) -> Result<Self> {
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
        let endpoint = chat_completions_url(&cfg.base_url);
        Ok(Self {
            cfg,
            endpoint,
            client,
            budget,
        })
    }

    pub fn budget_guard(&self) -> &BudgetGuard {
        &self.budget
    }

    fn optional_api_key(&self) -> Result<Option<String>> {
        let configured = self.cfg.api_key_file.is_some() || self.cfg.api_key_env.is_some();
        if let Some(path) = &self.cfg.api_key_file {
            let expanded = expand_tilde(path);
            if let Some(key) = read_secret_file(&self.cfg.profile_name, &expanded)? {
                return Ok(Some(key));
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
        if configured {
            return Err(DecideError::MissingCredentials {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "explicitly configured credential source missing or empty (key_file={:?}, key_env={:?})",
                    self.cfg.api_key_file, self.cfg.api_key_env
                ),
            });
        }
        Ok(None)
    }

    fn prepare_local(&self, request: &DecisionRequest) -> Result<PreparedCompat> {
        request.validate()?;
        let endpoint = self.endpoint.clone();
        validate_http_endpoint(&self.cfg.profile_name, &endpoint)?;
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
        let api_key = self.optional_api_key()?;
        if let Some(ref key) = api_key {
            validate_header_value(
                &self.cfg.profile_name,
                "Authorization",
                &format!("Bearer {key}"),
            )?;
        }
        let q_prompt = describe_questions(&request.questions);
        let max_out = self
            .cfg
            .max_output_tokens
            .unwrap_or_else(|| default_max_output_tokens(&request.questions))
            .max(1);
        let est_tokens = estimate_request_tokens(
            &parts,
            q_prompt.len() + build_system_prompt().len() + 64,
            max_out,
        );
        Ok(PreparedCompat {
            endpoint,
            api_key,
            render_format,
            parts,
            q_prompt,
            max_out,
            est_tokens,
        })
    }

    async fn execute_prepared(
        &self,
        request: &DecisionRequest,
        prep: PreparedCompat,
        reservation: OwnedBudgetReservation,
    ) -> Result<DecisionResponse> {
        let PreparedCompat {
            endpoint,
            api_key,
            render_format,
            parts,
            q_prompt,
            max_out,
            est_tokens,
        } = prep;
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

        let user_msg_content =
            if !self.cfg.supports_images && user_content.iter().all(|c| c["type"] == "text") {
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
            "max_tokens": max_out,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": build_system_prompt() },
                { "role": "user", "content": user_msg_content }
            ]
        });
        if self.cfg.use_logprobs {
            body["logprobs"] = json!(true);
        }

        let mut req_builder = self.client.post(&endpoint).json(&body);
        if let Some(ref key) = api_key {
            req_builder = req_builder.bearer_auth(key);
        }

        let started = Instant::now();
        let resp = req_builder
            .send()
            .await
            .map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: sanitize_error_text(&e.without_url().to_string(), api_key.as_deref()),
            })?;
        let latency_ms = started.elapsed().as_millis() as u64;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: sanitize_error_text(&e.without_url().to_string(), api_key.as_deref()),
        })?;

        if !status.is_success() {
            let text = sanitize_error_text(&String::from_utf8_lossy(&bytes), api_key.as_deref());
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

        let envelope: ChatEnvelope =
            serde_json::from_slice(&bytes).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid chat completion JSON: {}",
                    sanitize_error_text(&e.to_string(), api_key.as_deref())
                ),
            })?;

        // Reconcile reported usage independently BEFORE decoding typed choices.
        // Distinguish absent usage from malformed usage (charge valid sibling
        // counts conservatively, then surface a sanitized ProviderWire error).
        let (input_tokens, output_tokens) = match &envelope.usage {
            None | Some(Value::Null) => (est_tokens.saturating_sub(max_out), 0),
            Some(usage_val) => {
                let Some(obj) = usage_val.as_object() else {
                    return Err(DecideError::ProviderWire {
                        provider: self.cfg.profile_name.clone(),
                        detail: "malformed usage payload: expected JSON object".into(),
                    });
                };
                match serde_json::from_value::<ChatUsage>(usage_val.clone()) {
                    Ok(u) => {
                        reservation
                            .commit_actual(u.prompt_tokens.saturating_add(u.completion_tokens));
                        (u.prompt_tokens, u.completion_tokens)
                    }
                    Err(e) => {
                        let p_tok = obj.get("prompt_tokens").and_then(Value::as_u64);
                        let c_tok = obj.get("completion_tokens").and_then(Value::as_u64);
                        if p_tok.is_some() || c_tok.is_some() {
                            reservation.commit_actual(
                                p_tok.unwrap_or(0).saturating_add(c_tok.unwrap_or(0)),
                            );
                        }
                        return Err(DecideError::ProviderWire {
                            provider: self.cfg.profile_name.clone(),
                            detail: format!(
                                "malformed usage payload: {}",
                                sanitize_error_text(&e.to_string(), api_key.as_deref())
                            ),
                        });
                    }
                }
            }
        };

        let choices_val = envelope.choices.ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "chat completion omitted `choices`".into(),
        })?;
        let choices: Vec<ChatChoice> =
            serde_json::from_value(choices_val).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid choices payload: {}",
                    sanitize_error_text(&e.to_string(), api_key.as_deref())
                ),
            })?;

        let first = choices.first().ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "chat completion returned zero choices".into(),
        })?;
        let content = first.message.content.as_deref();
        let mut answers = decode_reply(
            &self.cfg.profile_name,
            &request.questions,
            content,
            api_key.as_deref(),
        )
        // A cut reply usually fails to parse; name the cause, not the symptom.
        .map_err(|e| {
            if first.finish_reason.as_deref() != Some("length") {
                return e;
            }
            DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "reply truncated at the output-token limit (max_output_tokens = {max_out}, \
                     finish_reason \"length\"); raise max_output_tokens for this profile or \
                     send fewer questions"
                ),
            }
        })?;

        let tokens = first
            .logprobs
            .as_ref()
            .zip(content)
            .and_then(|(lp, content)| Some((ReplyTokens::align(content, &lp.content)?, content)));
        let capped = tokens.is_some_and(|(t, content)| {
            cap_confidence(&t, strip_code_fences(content), &mut answers)
        });
        let calibration = if capped {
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

/// The typed answers in a chat completion's message content.
fn decode_reply(
    provider: &str,
    questions: &BTreeMap<String, DecisionQuestion>,
    content: Option<&str>,
    api_key: Option<&str>,
) -> Result<BTreeMap<String, DecisionAnswer>> {
    let wire = |detail: String| DecideError::ProviderWire {
        provider: provider.into(),
        detail,
    };
    let content =
        content.ok_or_else(|| wire("chat completion returned empty message content".into()))?;
    let payload: Value = serde_json::from_str(strip_code_fences(content)).map_err(|e| {
        wire(format!(
            "model did not emit valid JSON: {}",
            sanitize_error_text(&e.to_string(), api_key)
        ))
    })?;
    let root_obj = payload
        .as_object()
        .ok_or_else(|| wire("model output must be a JSON object".into()))?;
    let ans_map = match root_obj.get("answers") {
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(wire(
                "model output field `answers` must be a JSON object".into(),
            ));
        }
        None => root_obj,
    };

    let mut answers = BTreeMap::new();
    for (qid, q) in questions {
        let entry = ans_map
            .get(qid)
            .ok_or_else(|| wire(format!("model output missing answer for question {qid:?}")))?;
        answers.insert(qid.clone(), decode_compat_answer(provider, qid, q, entry)?);
    }
    Ok(answers)
}

/// Output-token limit for a batch: room for a pretty-printed answer object at
/// the two bytes per token assumed for input estimates, and never below
/// [`DEFAULT_OPENAI_MAX_OUTPUT_TOKENS`].
fn default_max_output_tokens(questions: &BTreeMap<String, DecisionQuestion>) -> u64 {
    let bytes: usize = questions
        .iter()
        .map(|(qid, q)| {
            let entries: usize = match q {
                DecisionQuestion::Boolean { .. } => 0,
                DecisionQuestion::Choice { options, .. } => {
                    options.keys().map(|key| key.len() + 24).sum()
                }
                DecisionQuestion::Rubric { levels, .. } => levels.len() * 24,
            };
            qid.len() + 48 + entries
        })
        .sum();
    (bytes.div_ceil(2) as u64).max(DEFAULT_OPENAI_MAX_OUTPUT_TOKENS)
}

fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let base = trimmed.strip_suffix("/chat/completions").unwrap_or(trimmed);
    format!("{base}/chat/completions")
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
struct ChatEnvelope {
    #[serde(default)]
    choices: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    #[serde(default)]
    finish_reason: Option<String>,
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
    #[serde(default)]
    token: String,
    logprob: f64,
    /// UTF-8 bytes of the token, which may split a character.
    #[serde(default)]
    bytes: Option<Vec<u8>>,
}

/// Where each logprob token ends in the message content.
struct ReplyTokens<'a> {
    content: &'a str,
    /// (end offset, logprob) in reply order.
    spans: Vec<(usize, f64)>,
}

impl<'a> ReplyTokens<'a> {
    /// `None` unless every logprob is usable and the tokens spell `content`,
    /// possibly followed by end-of-sequence tokens.
    fn align(content: &'a str, tokens: &[TokenLogprob]) -> Option<Self> {
        let mut spelled = Vec::with_capacity(content.len());
        let mut spans = Vec::with_capacity(tokens.len());
        for t in tokens {
            if !(t.logprob.is_finite() && t.logprob <= 0.0) {
                return None;
            }
            spelled.extend_from_slice(t.bytes.as_deref().unwrap_or(t.token.as_bytes()));
            spans.push((spelled.len(), t.logprob));
        }
        spelled
            .starts_with(content.as_bytes())
            .then_some(Self { content, spans })
    }

    /// Joint probability of the tokens overlapping `part`, a subslice of the
    /// content.
    fn probability(&self, part: &str) -> f64 {
        let start = part.as_ptr() as usize - self.content.as_ptr() as usize;
        let end = start + part.len();
        let mut from = 0;
        let mut logprob_sum = 0.0;
        for &(to, logprob) in &self.spans {
            if from < end && to > start {
                logprob_sum += logprob;
            }
            from = to;
        }
        logprob_sum.exp()
    }
}

fn raw_object(text: &str) -> Option<BTreeMap<String, &RawValue>> {
    serde_json::from_str(text).ok()
}

/// The text, within the reply, of the number that decided `answer`.
fn deciding_number<'a>(entry: &'a RawValue, answer: &DecisionAnswer) -> Option<&'a str> {
    let option = |key: &str| {
        let probabilities = raw_object(entry.get())?.get("probabilities")?.get();
        Some(raw_object(probabilities)?.get(key)?.get())
    };
    match answer {
        DecisionAnswer::Boolean { .. } => match raw_object(entry.get()) {
            Some(fields) => Some(
                fields
                    .get("probability")
                    .or_else(|| fields.get("noul"))?
                    .get(),
            ),
            None => Some(entry.get()),
        },
        DecisionAnswer::Choice { selected, .. } => option(selected),
        DecisionAnswer::Rubric { top_level, .. } => option(&top_level.to_string()),
    }
}

/// Lower each confidence to the probability the model gave the tokens of its
/// deciding number. Changes nothing and returns false if one cannot be found.
fn cap_confidence(
    tokens: &ReplyTokens<'_>,
    reply: &str,
    answers: &mut BTreeMap<String, DecisionAnswer>,
) -> bool {
    let caps = || -> Option<Vec<f64>> {
        let root = raw_object(reply)?;
        let entries = match root.get("answers") {
            Some(raw) => raw_object(raw.get())?,
            None => root,
        };
        answers
            .iter()
            .map(|(qid, answer)| {
                let number = deciding_number(entries.get(qid)?, answer)?;
                Some(tokens.probability(number))
            })
            .collect()
    };
    let Some(caps) = caps() else {
        return false;
    };
    for (answer, cap) in answers.values_mut().zip(caps) {
        let (DecisionAnswer::Boolean { confidence, .. }
        | DecisionAnswer::Choice { confidence, .. }
        | DecisionAnswer::Rubric { confidence, .. }) = answer;
        *confidence = confidence.min(cap);
    }
    true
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
                let indexed: BTreeMap<String, &String> = levels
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
        let after_lang = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        // Only treat as a fenced block when the opening fence ends at a newline or whitespace.
        if after_lang.starts_with(['\n', '\r']) {
            let inner = after_lang.trim_start();
            if let Some(stripped) = inner.strip_suffix("```") {
                return stripped.trim();
            }
        }
    }
    t
}

/// Overflow-safe normalization of strictly nonnegative finite weights.
/// Scales by `max_w` before summing so e.g. `[1e308, 1e308]` yields `[0.5, 0.5]`.
fn normalize_weights(provider: &str, qid: &str, raw: &[f64]) -> Result<Vec<f64>> {
    if raw.is_empty() {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("question {qid:?}: empty weight vector"),
        });
    }
    let mut max_w = 0.0f64;
    for (i, &w) in raw.iter().enumerate() {
        if !w.is_finite() || w < 0.0 {
            return Err(DecideError::ProviderWire {
                provider: provider.into(),
                detail: format!("question {qid:?}: weight[{i}] must be finite and >= 0, got {w}"),
            });
        }
        if w > max_w {
            max_w = w;
        }
    }
    if max_w == 0.0 {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("question {qid:?}: all weights are zero"),
        });
    }
    let scaled: Vec<f64> = raw.iter().map(|&w| w / max_w).collect();
    let sum: f64 = scaled.iter().sum();
    if !sum.is_finite() || sum <= 0.0 {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("question {qid:?}: normalized weight sum invalid ({sum})"),
        });
    }
    Ok(scaled.into_iter().map(|s| s / sum).collect())
}

#[async_trait]
impl DecisionProvider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        &self.cfg.profile_name
    }

    fn model(&self) -> &str {
        &self.cfg.model
    }

    fn endpoint(&self) -> Option<&str> {
        Some(&self.endpoint)
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: MAX_QUESTIONS_PER_BATCH,
            supports_images: self.cfg.supports_images,
            supports_documents: false,
            zero_output_tokens: false,
        }
    }

    fn preflight(&self, request: &DecisionRequest) -> Result<()> {
        let _ = self.prepare_local(request)?;
        Ok(())
    }

    fn prepare(self: Arc<Self>, request: &DecisionRequest) -> Result<crate::PreparedDecision> {
        let prep = self.prepare_local(request)?;
        let reservation = self.budget.reserve_owned(prep.est_tokens)?;
        let req = request.clone();
        Ok(crate::PreparedDecision::new(
            Some(reservation),
            move |res| {
                Box::pin(async move {
                    self.execute_prepared(
                        &req,
                        prep,
                        res.expect("openai_compat prepared reservation"),
                    )
                    .await
                })
            },
        ))
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse> {
        let prep = self.prepare_local(request)?;
        let reservation = self.budget.reserve_owned(prep.est_tokens)?;
        self.execute_prepared(request, prep, reservation).await
    }
}

fn decode_compat_answer(
    provider: &str,
    qid: &str,
    q: &DecisionQuestion,
    entry: &Value,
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
                })?;
            if !p.is_finite() || !(0.0..=1.0).contains(&p) {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: probability must be finite in [0, 1], got {p}"
                    ),
                });
            }
            let raw_conf = p.max(1.0 - p);
            Ok(DecisionAnswer::Boolean {
                probability: p,
                answer: p >= 0.5,
                confidence: raw_conf,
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
            let expected_keys: BTreeSet<&str> = options.keys().map(String::as_str).collect();
            let got_keys: BTreeSet<&str> = raw_probs.keys().map(String::as_str).collect();
            if expected_keys != got_keys {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: probability keys do not match requested options"
                    ),
                });
            }
            let keys: Vec<String> = options.keys().cloned().collect();
            let mut weights = Vec::with_capacity(keys.len());
            for k in &keys {
                let w = raw_probs[k]
                    .as_f64()
                    .ok_or_else(|| DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("question {qid:?}: probabilities[{k}] must be a number"),
                    })?;
                weights.push(w);
            }
            let norm = normalize_weights(provider, qid, &weights)?;
            let mut probs = BTreeMap::new();
            let mut selected = keys[0].clone();
            let mut p_max = -1.0f64;
            for (k, p) in keys.into_iter().zip(norm) {
                if p > p_max {
                    p_max = p;
                    selected = k.clone();
                }
                probs.insert(k, p);
            }
            Ok(DecisionAnswer::Choice {
                selected,
                probabilities: probs,
                confidence: p_max,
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
            let expected_keys: BTreeSet<String> =
                (0..levels.len()).map(|i| i.to_string()).collect();
            let got_keys: BTreeSet<String> = raw_probs.keys().cloned().collect();
            if expected_keys != got_keys {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: rubric probability keys do not match 0..{}",
                        levels.len()
                    ),
                });
            }
            let mut weights = Vec::with_capacity(levels.len());
            for i in 0..levels.len() {
                let key = i.to_string();
                let w = raw_probs[&key]
                    .as_f64()
                    .ok_or_else(|| DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("question {qid:?}: probabilities[{key}] must be a number"),
                    })?;
                weights.push(w);
            }
            // Compute ALL numeric scores and variance in strictly numeric level order
            // (0, 1, ..., n-1) rather than BTreeMap lexicographic order!
            let norm = normalize_weights(provider, qid, &weights)?;
            let mut probs = BTreeMap::new();
            let mut legend = BTreeMap::new();
            let mut expected = 0.0f64;
            let mut top_level = 0usize;
            let mut p_max = -1.0f64;
            for (i, (&p, desc)) in norm.iter().zip(levels.iter()).enumerate() {
                expected += (i as f64) * p;
                if p > p_max {
                    p_max = p;
                    top_level = i;
                }
                let key = i.to_string();
                probs.insert(key.clone(), p);
                legend.insert(key, desc.clone());
            }
            let denom = (levels.len().saturating_sub(1)).max(1) as f64;
            let variance: f64 = norm
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let d = (i as f64) - expected;
                    p * d * d
                })
                .sum();
            let max_sd = 0.5 * denom;
            let spread_conf = (1.0 - (variance.sqrt() / max_sd))
                .clamp(0.0, 1.0)
                .max(p_max);
            Ok(DecisionAnswer::Rubric {
                expected_score: expected,
                normalized_score: (expected / denom).clamp(0.0, 1.0),
                top_level,
                probabilities: probs,
                legend,
                confidence: spread_conf,
            })
        }
    }
}
