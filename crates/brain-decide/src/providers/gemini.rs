//! Native Google AI Studio Gemini Decisions API provider (`gemini-decision-2`,
//! `POST /v1beta/decisions`). Wire schema verified against `google-genai 3.12.0`
//! and live `generativelanguage.googleapis.com/v1beta/decisions`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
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

const PROB_SUM_TOLERANCE: f64 = 0.02;
const CHOICE_MAX_TOLERANCE: f64 = 1e-3;
const SCORE_CONSISTENCY_TOLERANCE: f64 = 0.05;
const MAX_ERROR_BODY_CHARS: usize = 512;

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
        let default_key_file =
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".braind/gemini_api_key"));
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
    budget: Arc<BudgetGuard>,
}

impl GeminiDecisionsProvider {
    pub fn new(cfg: GeminiDecisionsConfig) -> Result<Self> {
        let budget = Arc::new(BudgetGuard::new(cfg.budget));
        Self::with_shared_budget(cfg, budget)
    }

    pub fn with_shared_budget(
        cfg: GeminiDecisionsConfig,
        budget: Arc<BudgetGuard>,
    ) -> Result<Self> {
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
        if let Some(path) = &self.cfg.api_key_file {
            let expanded = expand_tilde(path);
            if let Some(key) = read_secret_file(&self.cfg.profile_name, &expanded)? {
                return Ok(key);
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

/// Read a secret key file, enforcing `0600` (no group/other bits) on Unix.
/// Returns `Ok(None)` strictly on `NotFound`; all access, permission, or empty-file
/// errors fail loudly rather than silently falling back.
pub(crate) fn read_secret_file(provider: &str, path: &Path) -> Result<Option<String>> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(DecideError::MissingCredentials {
                provider: provider.into(),
                detail: format!("cannot open key file {}: {e}", path.display()),
            });
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = file.metadata().map_err(|e| DecideError::MissingCredentials {
            provider: provider.into(),
            detail: format!("cannot stat key file {}: {e}", path.display()),
        })?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(DecideError::MissingCredentials {
                provider: provider.into(),
                detail: format!(
                    "key file {} has insecure permissions {:04o}; run `chmod 600 {}`",
                    path.display(),
                    mode,
                    path.display()
                ),
            });
        }
    }
    let mut raw = String::new();
    file.read_to_string(&mut raw)
        .map_err(|e| DecideError::MissingCredentials {
            provider: provider.into(),
            detail: format!("cannot read key file {}: {e}", path.display()),
        })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DecideError::MissingCredentials {
            provider: provider.into(),
            detail: format!("key file {} is empty", path.display()),
        });
    }
    Ok(Some(trimmed.to_string()))
}

pub(crate) fn sanitize_error_text(raw: &str, secret: Option<&str>) -> String {
    let mut out = raw.to_string();
    if let Some(s) = secret {
        if !s.is_empty() {
            out = out.replace(s, "[REDACTED]");
        }
    }
    if out.chars().count() > MAX_ERROR_BODY_CHARS {
        let truncated: String = out.chars().take(MAX_ERROR_BODY_CHARS).collect();
        format!("{truncated}…")
    } else {
        out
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
    answers: Option<BTreeMap<String, WireAnswer>>,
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
    questions: BTreeMap<&'a str, Value>,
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

fn require_unit_prob(provider: &str, qid: &str, field: &str, v: f64) -> Result<f64> {
    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("question {qid:?}: {field} must be finite in [0, 1], got {v}"),
        });
    }
    Ok(v)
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

        let mut wire_questions = BTreeMap::new();
        for (qid, q) in &request.questions {
            wire_questions.insert(qid.as_str(), question_to_wire(q));
        }
        // Include full serialized questions map (including question IDs & criteria).
        let q_bytes = serde_json::to_vec(&wire_questions).unwrap_or_default().len();
        let est_tokens = estimate_request_tokens(&parts, q_bytes, 0);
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
            .header("x-goog-api-key", &api_key)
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

        // Reconcile provider-reported usage immediately after envelope decode so
        // blocked or semantically malformed responses never drop billed usage.
        let reported_input = wire_resp.usage.as_ref().and_then(|u| {
            u.total_input_tokens
                .or(u.total_tokens)
                .or(u.initial_input_tokens)
        });
        let reported_output = wire_resp
            .usage
            .as_ref()
            .and_then(|u| u.total_output_tokens);
        if reported_input.is_some() || reported_output.is_some() {
            let actual = reported_input
                .unwrap_or(0)
                .saturating_add(reported_output.unwrap_or(0));
            reservation.commit_actual(actual);
        }
        let input_tokens = reported_input.unwrap_or(est_tokens);
        let output_tokens = reported_output.unwrap_or(0);

        if let Some(fb) = &wire_resp.prompt_feedback {
            if let Some(reason) = &fb.block_reason {
                let msg = sanitize_error_text(
                    fb.block_reason_message
                        .as_deref()
                        .unwrap_or("blocked by provider content filter"),
                    Some(&api_key),
                );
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

        let mut answers = BTreeMap::new();
        for (qid, q) in &request.questions {
            let ans = raw_answers.get(qid).ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("response missing answer for question {qid:?}"),
            })?;
            let converted = decode_gemini_answer(&self.cfg.profile_name, qid, q, ans)?;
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

fn decode_gemini_answer(
    provider: &str,
    qid: &str,
    q: &DecisionQuestion,
    ans: &WireAnswer,
) -> Result<DecisionAnswer> {
    match (q, ans) {
        (DecisionQuestion::Boolean { .. }, WireAnswer::Noul { noul, confidence }) => {
            let p = require_unit_prob(provider, qid, "noul", *noul)?;
            let c = require_unit_prob(provider, qid, "confidence", *confidence)?;
            Ok(DecisionAnswer::Boolean {
                probability: p,
                answer: p >= 0.5,
                confidence: c,
            })
        }
        (
            DecisionQuestion::Choice { options, .. },
            WireAnswer::Choice {
                choice,
                probabilities,
                confidence,
            },
        ) => {
            if !options.contains_key(choice) {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: returned choice {choice:?} not in requested options"
                    ),
                });
            }
            let expected_keys: BTreeSet<&str> = options.keys().map(String::as_str).collect();
            let got_keys: BTreeSet<&str> = probabilities.keys().map(String::as_str).collect();
            if expected_keys != got_keys {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: probability keys do not match requested options"
                    ),
                });
            }
            let mut probs = BTreeMap::new();
            let mut sum = 0.0f64;
            let mut max_p = -1.0f64;
            for k in options.keys() {
                let p = require_unit_prob(provider, qid, &format!("probabilities[{k}]"), probabilities[k])?;
                sum += p;
                if p > max_p {
                    max_p = p;
                }
                probs.insert(k.clone(), p);
            }
            if (sum - 1.0).abs() > PROB_SUM_TOLERANCE {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("question {qid:?}: choice probabilities sum to {sum}, expected ~1.0"),
                });
            }
            let chosen_p = probs[choice];
            if chosen_p + CHOICE_MAX_TOLERANCE < max_p {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: returned choice {choice:?} (p={chosen_p}) is below max probability {max_p}"
                    ),
                });
            }
            let c = require_unit_prob(provider, qid, "confidence", *confidence)?;
            Ok(DecisionAnswer::Choice {
                selected: choice.clone(),
                probabilities: probs,
                confidence: c,
            })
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
            let expected_keys: BTreeSet<String> =
                (0..levels.len()).map(|i| i.to_string()).collect();
            let got_keys: BTreeSet<String> = probabilities.keys().cloned().collect();
            if expected_keys != got_keys {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: rubric probability keys do not match 0..{}",
                        levels.len()
                    ),
                });
            }
            let mut probs = BTreeMap::new();
            let mut leg = BTreeMap::new();
            let mut sum = 0.0f64;
            let mut expected = 0.0f64;
            let mut top_level = 0usize;
            let mut best_p = -1.0f64;
            for (idx, desc) in levels.iter().enumerate() {
                let key = idx.to_string();
                let p = require_unit_prob(
                    provider,
                    qid,
                    &format!("probabilities[{key}]"),
                    probabilities[&key],
                )?;
                sum += p;
                expected += (idx as f64) * p;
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
            if (sum - 1.0).abs() > PROB_SUM_TOLERANCE {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("question {qid:?}: rubric probabilities sum to {sum}, expected ~1.0"),
                });
            }
            let max_idx = (levels.len().saturating_sub(1)) as f64;
            if !score.is_finite() || *score < 0.0 || *score > max_idx {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: score {score} outside valid range [0, {max_idx}]"
                    ),
                });
            }
            if (*score - expected).abs() > SCORE_CONSISTENCY_TOLERANCE {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: score {score} disagrees with expected score {expected}"
                    ),
                });
            }
            let c = require_unit_prob(provider, qid, "confidence", *confidence)?;
            let denom = max_idx.max(1.0);
            Ok(DecisionAnswer::Rubric {
                expected_score: *score,
                normalized_score: *score / denom,
                top_level,
                probabilities: probs,
                legend: leg,
                confidence: c,
            })
        }
        _ => Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("answer type mismatch for question {qid:?}"),
        }),
    }
}
