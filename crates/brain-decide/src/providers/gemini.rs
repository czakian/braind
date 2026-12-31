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

pub(crate) fn is_default_gemini_endpoint(endpoint: &str) -> bool {
    endpoint.starts_with("https://generativelanguage.googleapis.com/")
}

pub(crate) fn default_gemini_key_file(home: Option<&Path>) -> Option<PathBuf> {
    home.map(|h| h.join("gemini_api_key")).or_else(|| {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".braind/gemini_api_key"))
    })
}

/// Centralized credential resolution shared by standalone constructors and
/// `DecisionRegistry`. Implicit defaults apply ONLY to the official Google
/// endpoint when neither `api_key_file` nor `api_key_env` is explicitly set.
pub(crate) fn resolve_gemini_sources(
    endpoint: &str,
    api_key_file: &Option<PathBuf>,
    api_key_env: &Option<String>,
    default_home: Option<&Path>,
) -> (Option<PathBuf>, Option<String>) {
    if api_key_file.is_some() || api_key_env.is_some() {
        (api_key_file.clone(), api_key_env.clone())
    } else if is_default_gemini_endpoint(endpoint) {
        (default_gemini_key_file(default_home), Some("GEMINI_API_KEY".into()))
    } else {
        (None, None)
    }
}

impl Default for GeminiDecisionsConfig {
    fn default() -> Self {
        Self {
            profile_name: "gemini".into(),
            model: DEFAULT_GEMINI_DECISION_MODEL.into(),
            endpoint: DEFAULT_GEMINI_DECISIONS_ENDPOINT.into(),
            api_key_file: None,
            api_key_env: None,
            timeout: Duration::from_secs(30),
            budget: BudgetLimits::unbounded(),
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
        let (key_file, key_env) = resolve_gemini_sources(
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
                "no Gemini API key configured (checked key_file={key_file:?}, key_env={key_env:?}); \
                 live decision/triage calls require either an API key (~/.braind/gemini_api_key with \
                 chmod 600 or GEMINI_API_KEY) or a local decision model configured under \
                 [decide.providers.<name>] (kind = \"openai_compat\", endpoint = \"http://127.0.0.1:.../v1/chat/completions\") \
                 in ~/.braind/config.toml (profile = \"fixture\" is deterministic offline test data only, not real inference)"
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

pub(crate) fn validate_http_endpoint(provider: &str, endpoint: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(endpoint).map_err(|e| {
        DecideError::Config(format!("provider {provider:?}: invalid endpoint URL: {e}"))
    })?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some_and(|h| !h.is_empty()) => Ok(url),
        _ => Err(DecideError::Config(format!(
            "provider {provider:?}: endpoint must be an http:// or https:// URL with a host"
        ))),
    }
}

pub(crate) fn validate_header_value(provider: &str, header_name: &str, value: &str) -> Result<()> {
    reqwest::header::HeaderValue::from_str(value).map(|_| ()).map_err(|_| {
        DecideError::Config(format!(
            "provider {provider:?}: {header_name} credential contains invalid HTTP header bytes"
        ))
    })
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
struct WireEnvelope {
    #[serde(default)]
    answers: Option<Value>,
    #[serde(default)]
    prompt_feedback: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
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

struct PreparedGemini {
    api_key: String,
    render_format: crate::types::RenderFormat,
    parts: Vec<RenderedPart>,
    wire_questions: BTreeMap<String, Value>,
    est_tokens: u64,
}

impl GeminiDecisionsProvider {
    fn prepare_local(&self, request: &DecisionRequest) -> Result<PreparedGemini> {
        request.validate()?;
        validate_http_endpoint(&self.cfg.profile_name, &self.cfg.endpoint)?;
        let api_key = self.resolve_api_key()?;
        validate_header_value(&self.cfg.profile_name, "x-goog-api-key", &api_key)?;
        let render_format = request.render_format.unwrap_or_default();
        let parts = render_blocks(&request.blocks, render_format);
        let mut wire_questions = BTreeMap::new();
        for (qid, q) in &request.questions {
            wire_questions.insert(qid.clone(), question_to_wire(q));
        }
        let q_bytes = serde_json::to_vec(&wire_questions).unwrap_or_default().len();
        let est_tokens = estimate_request_tokens(&parts, q_bytes, 0);
        Ok(PreparedGemini {
            api_key,
            render_format,
            parts,
            wire_questions,
            est_tokens,
        })
    }

    async fn execute_prepared(
        &self,
        request: &DecisionRequest,
        prep: PreparedGemini,
        reservation: crate::budget::OwnedBudgetReservation,
    ) -> Result<DecisionResponse> {
        let PreparedGemini {
            api_key,
            render_format,
            parts,
            wire_questions,
            est_tokens,
        } = prep;
        let wire_req = WireRequest {
            model: &self.cfg.model,
            input: parts.iter().map(part_to_wire).collect(),
            questions: wire_questions
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect(),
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

        let envelope: WireEnvelope =
            serde_json::from_slice(&body_bytes).map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid response JSON: {}",
                    sanitize_error_text(&e.to_string(), Some(&api_key))
                ),
            })?;

        // Reconcile provider-reported usage independently BEFORE decoding
        // prompt_feedback or typed answers. Distinguish absent usage (None/Null)
        // from present malformed usage (require JSON object, extract each numeric
        // field independently without double-counting total_tokens + output).
        let mut malformed_usage_err: Option<DecideError> = None;
        let (input_tokens, output_tokens) = match &envelope.usage {
            None | Some(Value::Null) => (est_tokens, 0),
            Some(usage_val) => {
                if let Some(obj) = usage_val.as_object() {
                    let parsed_ok = serde_json::from_value::<WireUsage>(usage_val.clone());
                    let u_in = obj
                        .get("total_input_tokens")
                        .and_then(Value::as_u64)
                        .or_else(|| obj.get("initial_input_tokens").and_then(Value::as_u64));
                    let u_out = obj.get("total_output_tokens").and_then(Value::as_u64);
                    let u_tot = obj.get("total_tokens").and_then(Value::as_u64);
                    if u_in.is_some() || u_out.is_some() || u_tot.is_some() {
                        let comp = u_in.unwrap_or(0).saturating_add(u_out.unwrap_or(0));
                        let actual = comp.max(u_tot.unwrap_or(0));
                        reservation.commit_actual(actual);
                    }
                    match parsed_ok {
                        Ok(u) => {
                            let rep_out = u.total_output_tokens.unwrap_or(0);
                            let rep_in = u
                                .total_input_tokens
                                .or_else(|| u.total_tokens.map(|t| t.saturating_sub(rep_out)))
                                .or(u.initial_input_tokens)
                                .unwrap_or(est_tokens);
                            (rep_in, rep_out)
                        }
                        Err(e) => {
                            malformed_usage_err = Some(DecideError::ProviderWire {
                                provider: self.cfg.profile_name.clone(),
                                detail: format!(
                                    "malformed usage payload: {}",
                                    sanitize_error_text(&e.to_string(), Some(&api_key))
                                ),
                            });
                            (est_tokens, 0)
                        }
                    }
                } else {
                    malformed_usage_err = Some(DecideError::ProviderWire {
                        provider: self.cfg.profile_name.clone(),
                        detail: "malformed usage payload: expected JSON object".into(),
                    });
                    (est_tokens, 0)
                }
            }
        };

        if let Some(fb_val) = &envelope.prompt_feedback {
            if !fb_val.is_null() {
                let fb: WirePromptFeedback =
                    serde_json::from_value(fb_val.clone()).map_err(|e| {
                        DecideError::ProviderWire {
                            provider: self.cfg.profile_name.clone(),
                            detail: format!(
                                "malformed prompt_feedback: {}",
                                sanitize_error_text(&e.to_string(), Some(&api_key))
                            ),
                        }
                    })?;
                if let Some(reason) = &fb.block_reason {
                    let safe_reason = sanitize_error_text(reason, Some(&api_key));
                    let msg = sanitize_error_text(
                        fb.block_reason_message
                            .as_deref()
                            .unwrap_or("blocked by provider content filter"),
                        Some(&api_key),
                    );
                    return Err(DecideError::Blocked {
                        provider: self.cfg.profile_name.clone(),
                        reason: format!("{safe_reason}: {msg}"),
                    });
                }
            }
        }

        if let Some(err) = malformed_usage_err {
            return Err(err);
        }

        let answers_val = envelope.answers.ok_or_else(|| DecideError::ProviderWire {
            provider: self.cfg.profile_name.clone(),
            detail: "response omitted `answers` without a prompt_feedback block_reason".into(),
        })?;
        let raw_answers: BTreeMap<String, WireAnswer> = serde_json::from_value(answers_val)
            .map_err(|e| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!(
                    "invalid answers payload: {}",
                    sanitize_error_text(&e.to_string(), Some(&api_key))
                ),
            })?;

        let mut answers = BTreeMap::new();
        for (qid, q) in &request.questions {
            let ans = raw_answers.get(qid).ok_or_else(|| DecideError::ProviderWire {
                provider: self.cfg.profile_name.clone(),
                detail: format!("response missing answer for question {qid:?}"),
            })?;
            let converted =
                decode_gemini_answer(&self.cfg.profile_name, qid, q, ans, Some(&api_key))?;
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

#[async_trait]
impl DecisionProvider for GeminiDecisionsProvider {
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
            max_questions: MAX_QUESTIONS_PER_BATCH,
            supports_images: true,
            supports_documents: true,
            zero_output_tokens: true,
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
        Ok(crate::PreparedDecision::new(Some(reservation), move |res| {
            Box::pin(async move {
                self.execute_prepared(&req, prep, res.expect("gemini prepared reservation"))
                    .await
            })
        }))
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse> {
        let prep = self.prepare_local(request)?;
        let reservation = self.budget.reserve_owned(prep.est_tokens)?;
        self.execute_prepared(request, prep, reservation).await
    }
}

fn decode_gemini_answer(
    provider: &str,
    qid: &str,
    q: &DecisionQuestion,
    ans: &WireAnswer,
    secret: Option<&str>,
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
                        "question {qid:?}: returned choice {} not in requested options",
                        sanitize_error_text(choice, secret)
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
            let mut sum = 0.0f64;
            let mut raw = Vec::with_capacity(options.len());
            for k in options.keys() {
                let p = require_unit_prob(
                    provider,
                    qid,
                    &format!("probabilities[{k}]"),
                    probabilities[k],
                )?;
                sum += p;
                raw.push((k.clone(), p));
            }
            if (sum - 1.0).abs() > PROB_SUM_TOLERANCE || sum <= 0.0 {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: choice probabilities sum to {sum}, expected ~1.0"
                    ),
                });
            }
            // Normalize accepted rounded distribution so public output sums to 1.0.
            let mut probs = BTreeMap::new();
            let mut max_p = -1.0f64;
            for (k, p) in raw {
                let np = p / sum;
                if np > max_p {
                    max_p = np;
                }
                probs.insert(k, np);
            }
            let chosen_p = probs[choice];
            if chosen_p + CHOICE_MAX_TOLERANCE < max_p {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: returned choice {} (p={chosen_p}) is below max probability {max_p}",
                        sanitize_error_text(choice, secret)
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
            let mut sum = 0.0f64;
            let mut raw = Vec::with_capacity(levels.len());
            for idx in 0..levels.len() {
                let key = idx.to_string();
                let p = require_unit_prob(
                    provider,
                    qid,
                    &format!("probabilities[{key}]"),
                    probabilities[&key],
                )?;
                sum += p;
                raw.push(p);
            }
            if (sum - 1.0).abs() > PROB_SUM_TOLERANCE || sum <= 0.0 {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!(
                        "question {qid:?}: rubric probabilities sum to {sum}, expected ~1.0"
                    ),
                });
            }
            // Validate supplied legend entries agree with request levels; always emit
            // canonical legend derived from the requested rubric.
            for (k, v) in legend {
                let Ok(idx) = k.parse::<usize>() else {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("question {qid:?}: invalid legend key"),
                    });
                };
                if idx >= levels.len() {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("question {qid:?}: legend key {idx} out of range"),
                    });
                }
                if !v.is_empty() && v != &levels[idx] {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "question {qid:?}: legend[{idx}] contradicts requested rubric level"
                        ),
                    });
                }
            }
            let mut probs = BTreeMap::new();
            let mut leg = BTreeMap::new();
            let mut expected = 0.0f64;
            let mut top_level = 0usize;
            let mut best_p = -1.0f64;
            for (idx, (p, desc)) in raw.into_iter().zip(levels.iter()).enumerate() {
                let np = p / sum;
                expected += (idx as f64) * np;
                if np > best_p {
                    best_p = np;
                    top_level = idx;
                }
                let key = idx.to_string();
                probs.insert(key.clone(), np);
                leg.insert(key, desc.clone());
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
                expected_score: expected,
                normalized_score: (expected / denom).clamp(0.0, 1.0),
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
