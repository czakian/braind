//! Multi-model side-by-side decision execution and consensus comparison.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::consensus_kernel::{adjudicate_boolean_pair, PairVerdict};
use crate::error::{DecideError, Result};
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

fn to_bps(prob: f64) -> u16 {
    (prob.clamp(0.0, 1.0) * 10_000.0).round() as u16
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

/// Run `preflight` across every provider before dispatching any request, then
/// execute all selected providers concurrently against the exact same request
/// and assemble side-by-side comparison metrics.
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

    // Fail fast across ALL providers BEFORE spending any tokens or hitting any API.
    for provider in &providers {
        provider.preflight(request)?;
    }

    let mut set: JoinSet<(String, Result<DecisionResponse>)> = JoinSet::new();
    for provider in providers {
        let name = provider.name().to_string();
        let req_clone = request.clone();
        set.spawn(async move {
            let res = provider.decide(&req_clone).await;
            (name, res)
        });
    }

    let mut results: BTreeMap<String, DecisionResponse> = BTreeMap::new();
    let mut first_err: Option<DecideError> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((_name, Ok(resp))) => {
                results.insert(resp.provider.clone(), resp);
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

    let render_format = request.render_format.unwrap_or_default();
    let input_digest = request.input_digest();
    let mut comparisons = BTreeMap::new();
    let mut unanimous_count = 0usize;

    for qid in request.questions.keys() {
        let first_ans = &results[&profile_order[0]].answers[qid];
        let cmp = match first_ans {
            DecisionAnswer::Boolean { .. } => {
                let mut answers = BTreeMap::new();
                let mut probabilities = BTreeMap::new();
                let mut min_confidence = 1.0f64;
                for name in &profile_order {
                    if let DecisionAnswer::Boolean {
                        answer,
                        probability,
                        confidence,
                    } = &results[name].answers[qid]
                    {
                        answers.insert(name.clone(), *answer);
                        probabilities.insert(name.clone(), *probability);
                        if *confidence < min_confidence {
                            min_confidence = *confidence;
                        }
                    }
                }
                let first_val = answers[&profile_order[0]];
                let unanimous = answers.values().all(|&v| v == first_val);
                let max_spread = spread_f64(probabilities.values().copied());
                let pair_verdict = if profile_order.len() == 2 {
                    let p0 = to_bps(probabilities[&profile_order[0]]);
                    let p1 = to_bps(probabilities[&profile_order[1]]);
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
                for name in &profile_order {
                    if let DecisionAnswer::Choice {
                        selected: sel,
                        probabilities,
                        confidence,
                    } = &results[name].answers[qid]
                    {
                        selected.insert(name.clone(), sel.clone());
                        option_keys.extend(probabilities.keys().cloned());
                        if *confidence < min_confidence {
                            min_confidence = *confidence;
                        }
                    }
                }
                let first_sel = &selected[&profile_order[0]];
                let unanimous = selected.values().all(|v| v == first_sel);
                let mut max_spread = 0.0f64;
                for opt in option_keys {
                    let s = spread_f64(profile_order.iter().filter_map(|name| {
                        match &results[name].answers[qid] {
                            DecisionAnswer::Choice { probabilities, .. } => {
                                probabilities.get(&opt).copied()
                            }
                            _ => None,
                        }
                    }));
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
                    if let DecisionAnswer::Rubric {
                        top_level,
                        normalized_score,
                        confidence,
                        ..
                    } = &results[name].answers[qid]
                    {
                        top_levels.insert(name.clone(), *top_level);
                        normalized_scores.insert(name.clone(), *normalized_score);
                        if *confidence < min_confidence {
                            min_confidence = *confidence;
                        }
                    }
                }
                let first_lvl = top_levels[&profile_order[0]];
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
    let total_input_tokens = results.values().map(|r| r.usage.input_tokens).sum();
    let total_output_tokens = results.values().map(|r| r.usage.output_tokens).sum();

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
        },
    })
}
