//! Deterministic offline fixture provider for unit tests, CI, and frozen
//! `brain-evals` runs. Never performs network I/O.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::RwLock;

use async_trait::async_trait;

use crate::error::{DecideError, Result};
use crate::render::{render_blocks, RenderedPart};
use crate::types::{
    CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage, ProviderCapabilities, MAX_QUESTIONS_PER_BATCH,
};
use crate::DecisionProvider;

/// Offline deterministic provider: serves pre-registered responses keyed by
/// canonical `request_digest()` (blocks + questions + render_format) and
/// validates recorded answers against the requested batch. Falls back to a
/// deterministic structural heuristic when no exact fixture is recorded.
#[derive(Default)]
pub struct FixtureProvider {
    profile_name: String,
    recorded: RwLock<HashMap<String, BTreeMap<String, DecisionAnswer>>>,
}

impl FixtureProvider {
    pub fn new(profile_name: impl Into<String>) -> Self {
        Self {
            profile_name: profile_name.into(),
            recorded: RwLock::new(HashMap::new()),
        }
    }

    pub fn insert_recorded(
        &self,
        request_digest: String,
        answers: BTreeMap<String, DecisionAnswer>,
    ) {
        self.recorded
            .write()
            .expect("fixture rwlock poisoned")
            .insert(request_digest, answers);
    }

    pub fn record_for_request(
        &self,
        request: &DecisionRequest,
        answers: BTreeMap<String, DecisionAnswer>,
    ) -> Result<()> {
        request.validate()?;
        validate_answers_for_request(self.name(), request, &answers)?;
        self.insert_recorded(request.request_digest(), answers);
        Ok(())
    }
}

fn validate_unit_f64(provider: &str, qid: &str, field: &str, v: f64) -> Result<()> {
    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!("answer {qid:?}: {field} must be finite in [0, 1], got {v}"),
        });
    }
    Ok(())
}

/// Strictly validate a response answer map against its originating
/// [`DecisionRequest`] (exact question set, unit ranges, normalized
/// distributions, Boolean consistency, winning selections, rubric legend and
/// expected/normalized score consistency).
pub fn validate_answers_for_request(
    provider: &str,
    request: &DecisionRequest,
    answers: &BTreeMap<String, DecisionAnswer>,
) -> Result<()> {
    if answers.len() != request.questions.len() {
        return Err(DecideError::ProviderWire {
            provider: provider.into(),
            detail: format!(
                "recorded fixture has {} answers, expected {}",
                answers.len(),
                request.questions.len()
            ),
        });
    }
    for (qid, q) in &request.questions {
        let Some(ans) = answers.get(qid) else {
            return Err(DecideError::ProviderWire {
                provider: provider.into(),
                detail: format!("recorded fixture missing answer for question {qid:?}"),
            });
        };
        match (q, ans) {
            (
                DecisionQuestion::Boolean { .. },
                DecisionAnswer::Boolean {
                    probability,
                    answer,
                    confidence,
                },
            ) => {
                validate_unit_f64(provider, qid, "probability", *probability)?;
                validate_unit_f64(provider, qid, "confidence", *confidence)?;
                if *answer != (*probability >= 0.5) {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: answer={answer} contradicts probability={probability}"
                        ),
                    });
                }
            }
            (
                DecisionQuestion::Choice { options, .. },
                DecisionAnswer::Choice {
                    selected,
                    probabilities,
                    confidence,
                },
            ) => {
                if !options.contains_key(selected) {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("recorded fixture {qid:?}: selected option not in request"),
                    });
                }
                let want: BTreeSet<&str> = options.keys().map(String::as_str).collect();
                let got: BTreeSet<&str> = probabilities.keys().map(String::as_str).collect();
                if want != got {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("recorded fixture {qid:?}: choice probability keys mismatch"),
                    });
                }
                let mut sum = 0.0f64;
                let mut max_p = -1.0f64;
                for (&k, &p) in want.iter().map(|k| (k, &probabilities[*k])) {
                    validate_unit_f64(provider, qid, &format!("probabilities[{k}]"), p)?;
                    sum += p;
                    if p > max_p {
                        max_p = p;
                    }
                }
                if (sum - 1.0).abs() > 1e-4 {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: choice probabilities must be normalized (sum={sum})"
                        ),
                    });
                }
                if probabilities[selected] + 1e-3 < max_p {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("recorded fixture {qid:?}: selected option is not maximal"),
                    });
                }
                validate_unit_f64(provider, qid, "confidence", *confidence)?;
            }
            (
                DecisionQuestion::Rubric { levels, .. },
                DecisionAnswer::Rubric {
                    expected_score,
                    normalized_score,
                    top_level,
                    probabilities,
                    legend,
                    confidence,
                },
            ) => {
                let want: BTreeSet<String> = (0..levels.len()).map(|i| i.to_string()).collect();
                let got: BTreeSet<String> = probabilities.keys().cloned().collect();
                if want != got {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("recorded fixture {qid:?}: rubric probability keys mismatch"),
                    });
                }
                let want_legend: BTreeMap<String, String> = levels
                    .iter()
                    .enumerate()
                    .map(|(i, desc)| (i.to_string(), desc.clone()))
                    .collect();
                if legend != &want_legend {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!("recorded fixture {qid:?}: rubric legend does not match request levels"),
                    });
                }
                let mut sum = 0.0f64;
                let mut exp = 0.0f64;
                let mut best_idx = 0usize;
                let mut best_p = -1.0f64;
                for i in 0..levels.len() {
                    let key = i.to_string();
                    let p = probabilities[&key];
                    validate_unit_f64(provider, qid, &format!("probabilities[{key}]"), p)?;
                    sum += p;
                    exp += (i as f64) * p;
                    if p > best_p {
                        best_p = p;
                        best_idx = i;
                    }
                }
                if (sum - 1.0).abs() > 1e-4 {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: rubric probabilities must be normalized (sum={sum})"
                        ),
                    });
                }
                if *top_level >= levels.len() || probabilities[&top_level.to_string()] + 1e-3 < best_p {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: top_level={top_level} inconsistent with max level {best_idx}"
                        ),
                    });
                }
                let max_idx_f = (levels.len().saturating_sub(1)) as f64;
                if !expected_score.is_finite() || *expected_score < 0.0 || *expected_score > max_idx_f
                {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: expected_score={expected_score} outside [0, {max_idx_f}]"
                        ),
                    });
                }
                if !normalized_score.is_finite() || !(0.0..=1.0).contains(normalized_score) {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: normalized_score={normalized_score} outside [0, 1]"
                        ),
                    });
                }
                let max_idx = max_idx_f.max(1.0);
                if (*expected_score - exp).abs() > 1e-3 {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: expected_score={expected_score} inconsistent with {exp}"
                        ),
                    });
                }
                if (*normalized_score - (expected_score / max_idx)).abs() > 1e-3 {
                    return Err(DecideError::ProviderWire {
                        provider: provider.into(),
                        detail: format!(
                            "recorded fixture {qid:?}: normalized_score={normalized_score} inconsistent"
                        ),
                    });
                }
                validate_unit_f64(provider, qid, "confidence", *confidence)?;
            }
            _ => {
                return Err(DecideError::ProviderWire {
                    provider: provider.into(),
                    detail: format!("recorded fixture answer type mismatch for question {qid:?}"),
                });
            }
        }
    }
    Ok(())
}

#[async_trait]
impl DecisionProvider for FixtureProvider {
    fn name(&self) -> &str {
        if self.profile_name.is_empty() {
            "fixture"
        } else {
            &self.profile_name
        }
    }

    fn model(&self) -> &str {
        "deterministic-fixture-v1"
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
        let render_format = request.render_format.unwrap_or_default();
        let input_digest = request.input_digest();
        let request_digest = request.request_digest();

        if let Some(answers) = self
            .recorded
            .read()
            .expect("fixture rwlock poisoned")
            .get(&request_digest)
            .cloned()
        {
            validate_answers_for_request(self.name(), request, &answers)?;
            return Ok(DecisionResponse {
                provider: self.name().to_string(),
                model: self.model().to_string(),
                calibration: CalibrationKind::DeterministicFixture,
                render_format,
                input_digest,
                answers,
                usage: DecisionUsage {
                    input_tokens: 0,
                    output_tokens: 0,
                    latency_ms: 0,
                },
            });
        }

        let parts = render_blocks(&request.blocks, render_format);
        let text = parts
            .iter()
            .filter_map(|p| match p {
                RenderedPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();

        let mut answers = BTreeMap::new();
        for (qid, q) in &request.questions {
            let ans = heuristic_answer(&text, qid, q);
            answers.insert(qid.clone(), ans);
        }

        Ok(DecisionResponse {
            provider: self.name().to_string(),
            model: self.model().to_string(),
            calibration: CalibrationKind::DeterministicFixture,
            render_format,
            input_digest,
            answers,
            usage: DecisionUsage::default(),
        })
    }
}

fn heuristic_answer(text: &str, qid: &str, q: &DecisionQuestion) -> DecisionAnswer {
    let has_rust =
        text.contains("language=\"rust\"") || text.contains("```rust") || text.contains("fn ");
    let has_io_or_async = text.contains("uses_async=\"true\"")
        || text.contains("external_io=\"true\"")
        || text.contains("async fn")
        || text.contains("reqwest::")
        || text.contains("rusqlite::");
    let has_spec = text.contains("kind=\"spec\"")
        || text.contains("\"kind\": \"spec\"")
        || text.contains("quantifier");
    let has_pure_algo = has_rust
        && !has_io_or_async
        && (text.contains("pure=\"true\"")
            || text.contains("while ")
            || text.contains("saturating_")
            || text.contains("checked_")
            || text.contains("result<"));

    match q {
        DecisionQuestion::Boolean { instructions, .. } => {
            let inst = format!("{qid} {}", instructions.to_lowercase());
            let p = if inst.contains("missing") || inst.contains("insufficient") {
                if text.len() < 80 { 0.85 } else { 0.12 }
            } else if inst.contains("pure") || inst.contains("extract") {
                if has_pure_algo { 0.92 } else { 0.15 }
            } else if inst.contains("spec") || inst.contains("invariant") {
                if has_spec || has_pure_algo { 0.88 } else { 0.25 }
            } else {
                0.75
            };
            DecisionAnswer::Boolean {
                probability: p,
                answer: p >= 0.5,
                confidence: p.max(1.0 - p),
            }
        }
        DecisionQuestion::Choice { options, .. } => {
            let mut weights: Vec<(String, f64)> = options
                .keys()
                .map(|k| {
                    let kl = k.to_lowercase();
                    let w = if has_pure_algo
                        && has_spec
                        && (kl.contains("both") || kl.contains("plus"))
                    {
                        8.0
                    } else if (has_pure_algo && kl.contains("aeneas") && !kl.contains("plus"))
                        || (!has_rust && has_spec && kl.contains("lean4"))
                        || (has_io_or_async && kl.contains("test"))
                    {
                        7.0
                    } else if text.contains(&kl) {
                        5.0
                    } else {
                        1.0
                    };
                    (k.clone(), w)
                })
                .collect();
            let sum: f64 = weights.iter().map(|(_, w)| *w).sum();
            for (_, w) in &mut weights {
                *w /= sum;
            }
            let (selected, p_max) = weights
                .iter()
                .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .map(|(k, w)| (k.clone(), *w))
                .unwrap();
            let probabilities = weights.into_iter().collect();
            DecisionAnswer::Choice {
                selected,
                probabilities,
                confidence: p_max,
            }
        }
        DecisionQuestion::Rubric { levels, .. } => {
            let target_idx = if has_pure_algo || has_spec {
                levels.len().saturating_sub(1)
            } else {
                0
            };
            let mut probs = BTreeMap::new();
            let mut legend = BTreeMap::new();
            let high_p = 0.80;
            let rem_p = (1.0 - high_p) / ((levels.len() - 1).max(1) as f64);
            let mut expected = 0.0;
            for (i, desc) in levels.iter().enumerate() {
                let p = if i == target_idx { high_p } else { rem_p };
                expected += (i as f64) * p;
                probs.insert(i.to_string(), p);
                legend.insert(i.to_string(), desc.clone());
            }
            let denom = (levels.len() - 1).max(1) as f64;
            DecisionAnswer::Rubric {
                expected_score: expected,
                normalized_score: (expected / denom).clamp(0.0, 1.0),
                top_level: target_idx,
                probabilities: probs,
                legend,
                confidence: high_p,
            }
        }
    }
}
