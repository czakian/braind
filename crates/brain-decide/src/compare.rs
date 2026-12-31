//! Multi-model side-by-side decision execution and consensus comparison.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::consensus_kernel::{adjudicate_boolean_pair, PairVerdict};
use crate::error::{DecideError, Result};
use crate::providers::fixture::validate_answers_for_request;
use crate::types::{DecisionAnswer, DecisionRequest, DecisionResponse, RenderFormat};
use crate::DecisionProvider;

pub const MAX_COMPARE_PROFILES: usize = 8;
pub const DEFAULT_PAIR_MAX_SPREAD_BPS: u16 = 2_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairVerdictWire {
    AgreedTrue,
    AgreedFalse,
    Divergent,
}

impl std::fmt::Debug for PairVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AgreedTrue => "AgreedTrue",
            Self::AgreedFalse => "AgreedFalse",
            Self::Divergent => "Divergent",
        })
    }
}

impl From<PairVerdict> for PairVerdictWire {
    fn from(v: PairVerdict) -> Self {
        match v {
            PairVerdict::AgreedTrue => Self::AgreedTrue,
            PairVerdict::AgreedFalse => Self::AgreedFalse,
            PairVerdict::Divergent => Self::Divergent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum QuestionComparison {
    Boolean {
        answers: BTreeMap<String, bool>,
        probabilities: BTreeMap<String, f64>,
        unanimous: bool,
        max_spread: f64,
        min_confidence: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pair_verdict: Option<PairVerdictWire>,
    },
    Choice {
        selected: BTreeMap<String, String>,
        unanimous: bool,
        max_spread: f64,
        min_confidence: f64,
    },
    Rubric {
        top_levels: BTreeMap<String, usize>,
        normalized_scores: BTreeMap<String, f64>,
        unanimous: bool,
        max_spread: f64,
        min_confidence: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComparisonSummary {
    pub profiles_compared: usize,
    pub questions_total: usize,
    pub unanimous_count: usize,
    pub agreement_rate: f64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    /// Groups of profiles that resolve to the same model and endpoint.
    /// Agreement inside a group is one backend asked more than once, not
    /// independent corroboration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_backends: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MultiDecisionResponse {
    pub profile_order: Vec<String>,
    pub render_format: RenderFormat,
    pub input_digest: String,
    pub results: BTreeMap<String, DecisionResponse>,
    pub comparisons: BTreeMap<String, QuestionComparison>,
    pub summary: ComparisonSummary,
}

/// Quantize a probability in `[0.0, 1.0]` to integer basis points `0..=10_000`
/// while strictly preserving the `p >= 0.5` boolean decision threshold:
/// - `p < 0.5` maps to `0..=4_999` (never rounding `0.49999` up to `5_000`),
/// - `p >= 0.5` maps to `5_000..=10_000`.
///
/// Spread policy: `pair_verdict` evaluates
/// `adjudicate_boolean_pair(prob_to_bps(p_a), prob_to_bps(p_b), DEFAULT_PAIR_MAX_SPREAD_BPS)`
/// on these threshold-preserving basis points, guaranteeing
/// `(p >= 0.5) <==> (prob_to_bps(p) >= 5_000)` so `AgreedTrue` / `AgreedFalse`
/// can never contradict `answer` or `unanimous`.
pub fn prob_to_bps(prob: f64) -> u16 {
    if !prob.is_finite() {
        return 0;
    }
    let clamped = prob.clamp(0.0, 1.0);
    let rounded = (clamped * 10_000.0).round() as u16;
    if clamped < 0.5 {
        rounded.min(4_999)
    } else {
        rounded.clamp(5_000, 10_000)
    }
}

fn spread_f64(vals: impl Iterator<Item = f64>) -> f64 {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for v in vals {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
    }
    if min_v.is_finite() && max_v.is_finite() {
        (max_v - min_v).max(0.0)
    } else {
        0.0
    }
}

/// Validate a non-empty list of unique profile names (`1..=MAX_COMPARE_PROFILES`).
pub fn validate_profile_list(profiles: &[String]) -> Result<()> {
    if profiles.is_empty() || profiles.len() > MAX_COMPARE_PROFILES {
        return Err(DecideError::InvalidRequest(format!(
            "profiles must contain 1..={MAX_COMPARE_PROFILES} entries, got {}",
            profiles.len()
        )));
    }
    let mut seen = BTreeSet::new();
    for p in profiles {
        let trimmed = p.trim();
        if trimmed.is_empty() || trimmed != p {
            return Err(DecideError::InvalidRequest(format!(
                "invalid profile name {p:?}: must be non-empty without leading/trailing whitespace"
            )));
        }
        if !seen.insert(p.as_str()) {
            return Err(DecideError::InvalidRequest(format!(
                "duplicate profile name {p:?} in comparison list"
            )));
        }
    }
    Ok(())
}

fn shared_backends(providers: &[Arc<dyn DecisionProvider>]) -> Vec<Vec<String>> {
    let mut groups: Vec<((&str, Option<String>), Vec<String>)> = Vec::new();
    for provider in providers {
        // Parsing folds equivalent spellings of the scheme, host and port.
        let endpoint = provider.endpoint().map(|raw| {
            reqwest::Url::parse(raw).map_or_else(|_| raw.to_string(), |url| url.to_string())
        });
        let key = (provider.model(), endpoint);
        let name = provider.name().to_string();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, names)) => names.push(name),
            None => groups.push((key, vec![name])),
        }
    }
    groups
        .into_iter()
        .filter_map(|(_, names)| (names.len() > 1).then_some(names))
        .collect()
}

/// Prepare every provider locally (validating requests, endpoints, headers,
/// credentials, and coordinated budget reservations across shared scopes)
/// before dispatching any request. If any provider fails preparation, earlier
/// `PreparedDecision`s drop automatically and roll back their reservations with
/// zero HTTP requests sent.
///
/// Every completed response is validated against its scheduled profile name,
/// originating render format, input digest, and `validate_answers_for_request`
/// before comparison aggregation.
pub async fn decide_many(
    providers: Vec<Arc<dyn DecisionProvider>>,
    request: &DecisionRequest,
) -> Result<MultiDecisionResponse> {
    if providers.is_empty() || providers.len() > MAX_COMPARE_PROFILES {
        return Err(DecideError::InvalidRequest(format!(
            "profiles must contain 1..={MAX_COMPARE_PROFILES} entries, got {}",
            providers.len()
        )));
    }
    let profile_order: Vec<String> = providers.iter().map(|p| p.name().to_string()).collect();
    validate_profile_list(&profile_order)?;
    let shared_backends = shared_backends(&providers);

    // Phase 1: Validate ALL providers (request compatibility, modalities,
    // endpoints, headers, credentials) BEFORE touching any budget guard.
    for provider in &providers {
        provider.preflight(request)?;
    }

    // Phase 2: Build payloads and reserve budgets across every provider before
    // spawning any HTTP call; if admission fails, prior PreparedDecisions drop
    // automatically and roll back their reservations.
    let mut prepared = Vec::with_capacity(providers.len());
    for provider in providers {
        let name = provider.name().to_string();
        let prep = provider.prepare(request)?;
        prepared.push((name, prep));
    }

    let mut set: JoinSet<(String, Result<DecisionResponse>)> = JoinSet::new();
    for (name, prep) in prepared {
        set.spawn(async move {
            let res = prep.execute().await;
            (name, res)
        });
    }

    let render_format = request.render_format.unwrap_or_default();
    let input_digest = request.input_digest();
    let mut results: BTreeMap<String, DecisionResponse> = BTreeMap::new();
    let mut first_err: Option<DecideError> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((scheduled_name, Ok(resp))) => {
                let valid = validate_completed_response(
                    &scheduled_name,
                    request,
                    render_format,
                    &input_digest,
                    &resp,
                );
                match valid {
                    Ok(()) => {
                        if results.insert(scheduled_name.clone(), resp).is_some()
                            && first_err.is_none()
                        {
                            first_err = Some(DecideError::ProviderWire {
                                provider: scheduled_name,
                                detail: "duplicate provider result received".into(),
                            });
                        }
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            Ok((_name, Err(e))) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(join_err) => {
                if first_err.is_none() {
                    first_err = Some(DecideError::ProviderWire {
                        provider: "multi".into(),
                        detail: format!("provider task panicked or cancelled: {join_err}"),
                    });
                }
            }
        }
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    if results.len() != profile_order.len() {
        return Err(DecideError::ProviderWire {
            provider: "multi".into(),
            detail: format!(
                "expected {} provider results, got {}",
                profile_order.len(),
                results.len()
            ),
        });
    }

    let mut comparisons = BTreeMap::new();
    let mut unanimous_count = 0usize;

    for qid in request.questions.keys() {
        let first_name = &profile_order[0];
        let first_ans = lookup_answer(&results, first_name, qid)?;
        let cmp = match first_ans {
            DecisionAnswer::Boolean { .. } => {
                let mut answers = BTreeMap::new();
                let mut probabilities = BTreeMap::new();
                let mut min_confidence = 1.0f64;
                for name in &profile_order {
                    match lookup_answer(&results, name, qid)? {
                        DecisionAnswer::Boolean {
                            answer,
                            probability,
                            confidence,
                        } => {
                            answers.insert(name.clone(), *answer);
                            probabilities.insert(name.clone(), *probability);
                            if *confidence < min_confidence {
                                min_confidence = *confidence;
                            }
                        }
                        _ => {
                            return Err(DecideError::ProviderWire {
                                provider: name.clone(),
                                detail: format!(
                                    "question {qid:?}: expected boolean answer matching other providers"
                                ),
                            });
                        }
                    }
                }
                let first_val =
                    *answers
                        .get(first_name)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: first_name.clone(),
                            detail: format!("question {qid:?}: missing first boolean answer"),
                        })?;
                let unanimous = answers.values().all(|&v| v == first_val);
                let max_spread = spread_f64(probabilities.values().copied());
                let pair_verdict =
                    if profile_order.len() == 2 {
                        let p0 = prob_to_bps(*probabilities.get(&profile_order[0]).ok_or_else(
                            || DecideError::ProviderWire {
                                provider: profile_order[0].clone(),
                                detail: format!("question {qid:?}: missing boolean probability"),
                            },
                        )?);
                        let p1 = prob_to_bps(*probabilities.get(&profile_order[1]).ok_or_else(
                            || DecideError::ProviderWire {
                                provider: profile_order[1].clone(),
                                detail: format!("question {qid:?}: missing boolean probability"),
                            },
                        )?);
                        adjudicate_boolean_pair(p0, p1, DEFAULT_PAIR_MAX_SPREAD_BPS)
                            .ok()
                            .map(PairVerdictWire::from)
                    } else {
                        None
                    };
                if unanimous {
                    unanimous_count += 1;
                }
                QuestionComparison::Boolean {
                    answers,
                    probabilities,
                    unanimous,
                    max_spread,
                    min_confidence,
                    pair_verdict,
                }
            }
            DecisionAnswer::Choice { .. } => {
                let mut selected = BTreeMap::new();
                let mut min_confidence = 1.0f64;
                let mut option_keys: BTreeSet<String> = BTreeSet::new();
                let mut per_provider_probs: Vec<&BTreeMap<String, f64>> =
                    Vec::with_capacity(profile_order.len());
                for name in &profile_order {
                    match lookup_answer(&results, name, qid)? {
                        DecisionAnswer::Choice {
                            selected: sel,
                            probabilities,
                            confidence,
                        } => {
                            selected.insert(name.clone(), sel.clone());
                            option_keys.extend(probabilities.keys().cloned());
                            per_provider_probs.push(probabilities);
                            if *confidence < min_confidence {
                                min_confidence = *confidence;
                            }
                        }
                        _ => {
                            return Err(DecideError::ProviderWire {
                                provider: name.clone(),
                                detail: format!(
                                    "question {qid:?}: expected choice answer matching other providers"
                                ),
                            });
                        }
                    }
                }
                let first_sel =
                    selected
                        .get(first_name)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: first_name.clone(),
                            detail: format!("question {qid:?}: missing first choice answer"),
                        })?;
                let unanimous = selected.values().all(|v| v == first_sel);
                let mut max_spread = 0.0f64;
                for opt in option_keys {
                    let s = spread_f64(
                        per_provider_probs
                            .iter()
                            .filter_map(|probs| probs.get(&opt).copied()),
                    );
                    if s > max_spread {
                        max_spread = s;
                    }
                }
                if unanimous {
                    unanimous_count += 1;
                }
                QuestionComparison::Choice {
                    selected,
                    unanimous,
                    max_spread,
                    min_confidence,
                }
            }
            DecisionAnswer::Rubric { .. } => {
                let mut top_levels = BTreeMap::new();
                let mut normalized_scores = BTreeMap::new();
                let mut min_confidence = 1.0f64;
                for name in &profile_order {
                    match lookup_answer(&results, name, qid)? {
                        DecisionAnswer::Rubric {
                            top_level,
                            normalized_score,
                            confidence,
                            ..
                        } => {
                            top_levels.insert(name.clone(), *top_level);
                            normalized_scores.insert(name.clone(), *normalized_score);
                            if *confidence < min_confidence {
                                min_confidence = *confidence;
                            }
                        }
                        _ => {
                            return Err(DecideError::ProviderWire {
                                provider: name.clone(),
                                detail: format!(
                                    "question {qid:?}: expected rubric answer matching other providers"
                                ),
                            });
                        }
                    }
                }
                let first_lvl =
                    *top_levels
                        .get(first_name)
                        .ok_or_else(|| DecideError::ProviderWire {
                            provider: first_name.clone(),
                            detail: format!("question {qid:?}: missing first rubric answer"),
                        })?;
                let unanimous = top_levels.values().all(|&v| v == first_lvl);
                let max_spread = spread_f64(normalized_scores.values().copied());
                if unanimous {
                    unanimous_count += 1;
                }
                QuestionComparison::Rubric {
                    top_levels,
                    normalized_scores,
                    unanimous,
                    max_spread,
                    min_confidence,
                }
            }
        };
        comparisons.insert(qid.clone(), cmp);
    }

    let questions_total = request.questions.len();
    let agreement_rate = if questions_total == 0 {
        1.0
    } else {
        unanimous_count as f64 / questions_total as f64
    };
    let profiles_compared = results.len();
    let mut total_input_tokens = 0u64;
    let mut total_output_tokens = 0u64;
    for (name, resp) in &results {
        total_input_tokens = total_input_tokens
            .checked_add(resp.usage.input_tokens)
            .ok_or_else(|| DecideError::ProviderWire {
                provider: name.clone(),
                detail: "aggregated input_tokens overflowed u64".into(),
            })?;
        total_output_tokens = total_output_tokens
            .checked_add(resp.usage.output_tokens)
            .ok_or_else(|| DecideError::ProviderWire {
                provider: name.clone(),
                detail: "aggregated output_tokens overflowed u64".into(),
            })?;
    }

    Ok(MultiDecisionResponse {
        profile_order,
        render_format,
        input_digest,
        results,
        comparisons,
        summary: ComparisonSummary {
            profiles_compared,
            questions_total,
            unanimous_count,
            agreement_rate,
            total_input_tokens,
            total_output_tokens,
            shared_backends,
        },
    })
}

fn validate_completed_response(
    scheduled_name: &str,
    request: &DecisionRequest,
    expected_render_format: RenderFormat,
    expected_input_digest: &str,
    resp: &DecisionResponse,
) -> Result<()> {
    if resp.provider != scheduled_name {
        return Err(DecideError::ProviderWire {
            provider: scheduled_name.to_string(),
            detail: format!(
                "response provider identity mismatch: expected {scheduled_name:?}, got {:?}",
                resp.provider
            ),
        });
    }
    if resp.render_format != expected_render_format {
        return Err(DecideError::ProviderWire {
            provider: scheduled_name.to_string(),
            detail: format!(
                "response render_format mismatch: expected {expected_render_format:?}, got {:?}",
                resp.render_format
            ),
        });
    }
    if resp.input_digest != expected_input_digest {
        return Err(DecideError::ProviderWire {
            provider: scheduled_name.to_string(),
            detail: "response input_digest does not match originating request".into(),
        });
    }
    validate_answers_for_request(scheduled_name, request, &resp.answers)
}

fn lookup_answer<'a>(
    results: &'a BTreeMap<String, DecisionResponse>,
    name: &str,
    qid: &str,
) -> Result<&'a DecisionAnswer> {
    let resp = results.get(name).ok_or_else(|| DecideError::ProviderWire {
        provider: name.to_string(),
        detail: "missing validated provider result".into(),
    })?;
    resp.answers
        .get(qid)
        .ok_or_else(|| DecideError::ProviderWire {
            provider: name.to_string(),
            detail: format!("missing answer for question {qid:?}"),
        })
}
