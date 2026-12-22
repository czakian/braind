//! Native Google AI Studio Gemini Decisions API provider (`gemini-decision-2`,
//! `POST /v1beta/decisions`). Wire schema verified against `google-genai 3.12.0`
//! and live `generativelanguage.googleapis.com/v1beta/decisions`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::budget::{BudgetGuard, BudgetLimits};
use crate::error::{DecideError, Result};
use crate::render::{estimate_request_tokens, render_blocks, RenderedPart};
use crate::types::{
    CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage, MediaSource, ProviderCapabilities, MAX_QUESTIONS_PER_BATCH,
};
use crate::DecisionProvider;

pub const DEFAULT_GEMINI_DECISIONS_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";
pub const DEFAULT_GEMINI_DECISION_MODEL: &str = "gemini-decision-2";

#[derive(Debug, Clone)]
pub struct GeminiDecisionsConfig {
    pub profile_name: String,
    pub model: String,
    pub endpoint: String,
    pub api_key_file: Option<PathBuf>,
    pub api_key_env: Option<String>,
    pub timeout: Duration,
    pub budget: BudgetLimits,
}

impl Default for GeminiDecisionsConfig {
    fn default() -> Self {
        let default_key_file = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".braind/gemini_api_key"));
        Self {
            profile_name: "gemini".into(),
            model: DEFAULT_GEMINI_DECISION_MODEL.into(),
            endpoint: DEFAULT_GEMINI_DECISIONS_ENDPOINT.into(),
            api_key_file: default_key_file,
            api_key_env: Some("GEMINI_API_KEY".into()),
            timeout: Duration::from_secs(30),
            budget: BudgetLimits::free_tier(),
        }
    }
}

pub struct GeminiDecisionsProvider {
    cfg: GeminiDecisionsConfig,
    client: reqwest::Client,
    budget: BudgetGuard,
}

impl GeminiDecisionsProvider {
    pub fn new(cfg: GeminiDecisionsConfig) -> Result<Self> {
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

    pub fn budget_guard(&self) -> &BudgetGuard {
        &self.budget
    }

    fn resolve_api_key(&self) -> Result<String> {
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
                    return Ok(trimmed.to_string());
                }
            }
        }
        if let Some(env_name) = &self.cfg.api_key_env {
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
                "set a 0600 key file at {:?} or env var {:?}",
                self.cfg.api_key_file, self.cfg.api_key_env
            ),
        })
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
struct WireResponse {
    #[serde(default)]
    answers: Option<IndexMap<String, WireAnswer>>,
    #[serde(default)]
    prompt_feedback: Option<WirePromptFeedback>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct WirePromptFeedback {
    #[serde(default)]
    block_reason: Option<String>,
    #[serde(default)]
    block_reason_message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default)]
    total_input_tokens: Option<u64>,
    #[serde(default)]
    total_output_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
    #[serde(default)]
    initial_input_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireAnswer {
    Noul {
        noul: f64,
        confidence: f64,
    },
    Choice {
        choice: String,
        probabilities: BTreeMap<String, f64>,
        confidence: f64,
    },
    Score {
        score: f64,
        probabilities: BTreeMap<String, f64>,
        legend: BTreeMap<String, String>,
        confidence: f64,
    },
}

#[derive(Debug, Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    input: Vec<Value>,
    questions: IndexMap<&'a str, Value>,
}

fn part_to_wire(part: &RenderedPart) -> Value {
    match part {
        RenderedPart::Text(text) => json!({
            "type": "text",
            "text": text,
        }),
        RenderedPart::Image { mime_type, source } => match source {
            MediaSource::Base64 { data } => json!({
                "type": "image",
                "mime_type": mime_type,
                "data": data.trim(),
            }),
            MediaSource::Uri { uri } => json!({
                "type": "image",
                "mime_type": mime_type,
                "uri": uri.trim(),
            }),
        },
        RenderedPart::Document { mime_type, source } => match source {
            MediaSource::Base64 { data } => json!({
                "type": "document",
                "mime_type": mime_type,
                "data": data.trim(),
            }),
            MediaSource::Uri { uri } => json!({
                "type": "document",
                "mime_type": mime_type,
                "uri": uri.trim(),
            }),
        },
    }
}

fn question_to_wire(q: &DecisionQuestion) -> Value {
    match q {
        DecisionQuestion::Boolean {
            instructions,
            true_description,
            false_description,
        } => {
            let mut obj = json!({
                "type": "noul",
                "instructions": instructions,
            });
            if true_description.is_some() || false_description.is_some() {
                let mut crit = serde_json::Map::new();
                if let Some(t) = true_description {
                    crit.insert("true_description".into(), json!(t));
                }
                if let Some(f) = false_description {
                    crit.insert("false_description".into(), json!(f));
                }
                obj["criteria"] = Value::Object(crit);
            }
            obj
        }
        DecisionQuestion::Choice {
            instructions,
            options,
        } => json!({
            "type": "choice",
            "instructions": instructions,
            "criteria": options,
        }),
        DecisionQuestion::Rubric {
            instructions,
            levels,
        } => json!({
            "type": "score",
            "instructions": instructions,
            "criteria": levels,
        }),
    }
}

#[async_trait]
impl DecisionProvider for GeminiDecisionsProvider {
    fn name(&self) -> &str {
        &self.cfg.profile_name
    }

    fn model(&self) -> &str {
        &self.cfg.model
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: MAX_QUESTIONS_PER_BATCH,
            supports_images: true,
            supports_documents: true,
            zero_output_tokens: true,
        }
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse> {
        request.validate()?;
        let api_key = self.resolve_api_key()?;
        let render_format = request.render_format.unwrap_or_default();
        let parts = render_blocks(&request.blocks, render_format);

        let mut wire_questions = IndexMap::with_capacity(request.questions.len());
        let mut q_chars = 0usize;
        for (qid, q) in &request.questions {
            let wq = question_to_wire(q);
            q_chars += wq.to_string().len();
            wire_questions.insert(qid.as_str(), wq);
        }

        let est_tokens = estimate_request_tokens(&parts, q_chars);
        let reservation = self.budget.reserve(est_tokens)?;

        let wire_req = WireRequest {
            model: &self.cfg.model,
            input: parts.iter().map(part_to_wire).collect(),
            questions: wire_questions,
        };

        let started = Instant::now();
        let resp = self
            .client
            .post(&self.cfg.endpoint)
            .header("x-goog-api-key", api_key)
            .json(&wire_req)
            .send()
            .await
            .map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: e.to_string(),
            })?;
        let latency_ms = started.elapsed().as_millis() as u64;
        let status = resp.status();
        let body_bytes = resp.bytes().await.map_err(|e| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: format!("reading response body: {e}"),
        })?;

        if !status.is_success() {
            let text = String::from_utf8_lossy(&body_bytes).into_owned();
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

        let wire_resp: WireResponse =
            serde_json::from_slice(&body_bytes).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("invalid response JSON: {e}"),
            })?;

        if let Some(fb) = &wire_resp.prompt_feedback {
            if let Some(reason) = &fb.block_reason {
                let msg = fb
                    .block_reason_message
                    .as_deref()
                    .unwrap_or("blocked by provider content filter");
                return Err(DecideError::Blocked {
                    provider: self.cfg.profile_name.clone(),
                    reason: format!("{reason}: {msg}"),
                });
            }
        }

        let raw_answers = wire_resp.answers.ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "response omitted `answers` without a prompt_feedback block_reason".into(),
        })?;

        let input_tokens = wire_resp
            .usage
            .as_ref()
            .and_then(|u| {
                u.total_input_tokens
                    .or(u.total_tokens)
                    .or(u.initial_input_tokens)
            })
            .unwrap_or(est_tokens);
        let output_tokens = wire_resp
            .usage
            .as_ref()
            .and_then(|u| u.total_output_tokens)
            .unwrap_or(0);
        reservation.commit_actual(input_tokens.saturating_add(output_tokens));

        let mut answers = BTreeMap::new();
        for (qid, q) in &request.questions {
            let ans = raw_answers.get(qid).ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("response missing answer for question {qid:?}"),
            })?;
            let converted = match (q, ans) {
                (DecisionQuestion::Boolean { .. }, WireAnswer::Noul { noul, confidence }) => {
                    let p = noul.clamp(0.0, 1.0);
                    DecisionAnswer::Boolean {
                        probability: p,
                        answer: p >= 0.5,
                        confidence: confidence.clamp(0.0, 1.0),
                    }
                }
                (
                    DecisionQuestion::Choice { options, .. },
                    WireAnswer::Choice {
                        choice,
                        probabilities,
                        confidence,
                    },
                ) => {
                    let mut probs = BTreeMap::new();
                    for k in options.keys() {
                        probs.insert(
                            k.clone(),
                            probabilities.get(k).copied().unwrap_or(0.0).clamp(0.0, 1.0),
                        );
                    }
                    DecisionAnswer::Choice {
                        selected: choice.clone(),
                        probabilities: probs,
                        confidence: confidence.clamp(0.0, 1.0),
                    }
                }
                (
                    DecisionQuestion::Rubric { levels, .. },
                    WireAnswer::Score {
                        score,
                        probabilities,
                        legend,
                        confidence,
                    },
                ) => {
                    let denom = (levels.len().saturating_sub(1)).max(1) as f64;
                    let mut probs = BTreeMap::new();
                    let mut leg = BTreeMap::new();
                    let mut top_level = 0usize;
                    let mut best_p = -1.0f64;
                    for (idx, desc) in levels.iter().enumerate() {
                        let key = idx.to_string();
                        let p = probabilities
                            .get(&key)
                            .copied()
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0);
                        if p > best_p {
                            best_p = p;
                            top_level = idx;
                        }
                        probs.insert(key.clone(), p);
                        leg.insert(
                            key.clone(),
                            legend.get(&key).cloned().unwrap_or_else(|| desc.clone()),
                        );
                    }
                    DecisionAnswer::Rubric {
                        expected_score: *score,
                        normalized_score: (*score / denom).clamp(0.0, 1.0),
                        top_level,
                        probabilities: probs,
                        legend: leg,
                        confidence: confidence.clamp(0.0, 1.0),
                    }
                }
                _ => {
                    return Err(DecideError::ProviderWire {
                        provider: self.cfg.profile_name.clone(),
                        detail: format!("answer type mismatch for question {qid:?}"),
                    })
                }
            };
            answers.insert(qid.clone(), converted);
        }

        Ok(DecisionResponse {
            provider: self.cfg.profile_name.clone(),
            model: self.cfg.model.clone(),
            calibration: CalibrationKind::NativeDecisionApi,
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
