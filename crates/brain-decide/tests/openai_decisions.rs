//! Mock-HTTP tests for `OpenAiDecisionsProvider` (`POST /v1/decisions`,
//! `gpt-6-luna`) and multi-model comparison (`decide_many`, zero-spend preflight).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use brain_decide::{
    decide_many, BudgetLimits, CalibrationKind, DecideConfig, DecideError, DecisionAnswer,
    DecisionProvider, DecisionQuestion, DecisionRequest, DecisionRegistry, FixtureProvider,
    GeminiDecisionsConfig, GeminiDecisionsProvider, InputBlock, MediaSource,
    OpenAiDecisionsConfig, OpenAiDecisionsProvider, PairVerdict, PairVerdictWire,
    ProviderProfileConfig, QuestionComparison,
};
use serde_json::{json, Value};

async fn spawn_router(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr.to_string()
}

fn write_key_file(dir: &tempfile::TempDir, name: &str, value: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, value).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

fn sample_request() -> DecisionRequest {
    let mut opts = BTreeMap::new();
    opts.insert("aeneas_lean4".into(), "Direct Rust extraction".into());
    opts.insert("tests_only".into(), "Unit tests only".into());

    let mut questions = BTreeMap::new();
    questions.insert(
        "is_pure".into(),
        DecisionQuestion::Boolean {
            instructions: "Is this function pure?".into(),
            true_description: Some("No I/O or mutation".into()),
            false_description: Some("Performs I/O or mutation".into()),
        },
    );
    questions.insert(
        "route".into(),
        DecisionQuestion::Choice {
            instructions: "Choose verification route.".into(),
            options: opts,
        },
    );
    questions.insert(
        "roi".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate formal proof ROI.".into(),
            levels: vec![
                "Low — trivial glue".into(),
                "Medium — moderate risk".into(),
                "High — critical invariant".into(),
            ],
        },
    );

    DecisionRequest {
        blocks: vec![InputBlock::Code {
            path: "src/lib.rs".into(),
            sha256: None,
            language: "rust".into(),
            symbol: Some("add".into()),
            source: "pub fn add(a: u64, b: u64) -> Option<u64> { a.checked_add(b) }".into(),
            traits: None,
        }],
        questions,
        render_format: None,
    }
}

fn openai_ok_envelope() -> Value {
    json!({
        "model": "gpt-6-luna",
        "answers": [
            {
                "type": "predicate",
                "name": "is_pure",
                "probability": 0.94
            },
            {
                "type": "score",
                "name": "roi",
                "score": 1.7,
                "probabilities": [
                    { "value": 0, "label": "Low", "probability": 0.05 },
                    { "value": 1, "label": "Medium", "probability": 0.20 },
                    { "value": 2, "label": "High", "probability": 0.75 }
                ],
                "confidence": 0.71
            },
            {
                "type": "choice",
                "name": "route",
                "choice": "aeneas_lean4",
                "probabilities": [
                    { "value": "aeneas_lean4", "probability": 0.88 },
                    { "value": "tests_only", "probability": 0.12 }
                ],
                "confidence": 0.85
            }
        ],
        "usage": {
            "input_tokens": 500,
            "input_tokens_details": {
                "cached_tokens": 300,
                "cache_write_tokens": 0
            },
            "output_tokens": 0,
            "output_tokens_details": {
                "reasoning_tokens": 0
            },
            "total_tokens": 500
        }
    })
}

fn gemini_ok_envelope(prob_true: f64, route_a: f64) -> Value {
    json!({
        "answers": {
            "is_pure": {
                "type": "noul",
                "noul": prob_true,
                "confidence": prob_true.max(1.0 - prob_true)
            },
            "route": {
                "type": "choice",
                "choice": if route_a >= 0.5 { "aeneas_lean4" } else { "tests_only" },
                "probabilities": {
                    "aeneas_lean4": route_a,
                    "tests_only": 1.0 - route_a
                },
                "confidence": route_a.max(1.0 - route_a)
            },
            "roi": {
                "type": "score",
                "score": 1.70,
                "probabilities": { "0": 0.05, "1": 0.20, "2": 0.75 },
                "legend": {
                    "0": "Low — trivial glue",
                    "1": "Medium — moderate risk",
                    "2": "High — critical invariant"
                },
                "confidence": 0.75
            }
        },
        "usage": {
            "total_input_tokens": 420,
            "total_output_tokens": 0,
            "total_tokens": 420
        }
    })
}

#[tokio::test]
async fn openai_decisions_wire_roundtrip_and_cached_token_accounting() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = write_key_file(&dir, "openai_api_key", "mock-openai-test-key\n");
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let cap_clone = Arc::clone(&captured);

    let app = Router::new().route(
        "/v1/decisions",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let cap = Arc::clone(&cap_clone);
            async move {
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer mock-openai-test-key")
                );
                cap.lock().await.push(body);
                Json(openai_ok_envelope())
            }
        }),
    );
    let addr = spawn_router(app).await;
    let provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{addr}/v1/decisions"),
        api_key_file: Some(key_file),
        prompt_cache_key: Some("braind-cache-v1".into()),
        timeout: Duration::from_secs(5),
        budget: BudgetLimits::free_tier(),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();

    let resp = provider.decide(&sample_request()).await.unwrap();
    assert_eq!(resp.provider, "openai");
    assert_eq!(resp.model, "gpt-6-luna");
    assert_eq!(resp.calibration, CalibrationKind::NativeDecisionApi);
    // cached_tokens (300) MUST NOT be double-added to input_tokens (500).
    assert_eq!(resp.usage.input_tokens, 500);
    assert_eq!(resp.usage.output_tokens, 0);
    assert_eq!(provider.budget_guard().snapshot().total_tokens_used, 500);

    match &resp.answers["is_pure"] {
        DecisionAnswer::Boolean {
            probability,
            answer,
            ..
        } => {
            assert!((*probability - 0.94).abs() < 1e-9);
            assert!(*answer);
        }
        other => panic!("expected Boolean, got {other:?}"),
    }
    match &resp.answers["route"] {
        DecisionAnswer::Choice {
            selected,
            confidence,
            ..
        } => {
            assert_eq!(selected, "aeneas_lean4");
            assert!((*confidence - 0.85).abs() < 1e-9);
        }
        other => panic!("expected Choice, got {other:?}"),
    }
    match &resp.answers["roi"] {
        DecisionAnswer::Rubric {
            expected_score,
            top_level,
            legend,
            ..
        } => {
            assert!((*expected_score - 1.7).abs() < 1e-6);
            assert_eq!(*top_level, 2);
            // Full original rubric text preserved in legend across providers.
            assert_eq!(legend["0"], "Low — trivial glue");
        }
        other => panic!("expected Rubric, got {other:?}"),
    }

    let sent = captured.lock().await;
    assert_eq!(sent.len(), 1);
    let body = &sent[0];
    assert_eq!(body["model"], "gpt-6-luna");
    assert_eq!(body["prompt_cache_key"], "braind-cache-v1");
    assert_eq!(body["input"][0]["role"], "user");
    assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
    // BTreeMap order: is_pure, roi, route.
    let qs = body["questions"].as_array().unwrap();
    assert_eq!(qs[0]["type"], "predicate");
    assert_eq!(qs[0]["name"], "is_pure");
    assert!(qs[0]["instructions"].as_str().unwrap().contains("True condition:"));
    assert_eq!(qs[1]["type"], "score");
    assert_eq!(qs[1]["levels"][0]["label"], "Low");
    assert_eq!(qs[1]["levels"][0]["description"], "trivial glue");
    assert_eq!(qs[2]["type"], "choice");
    assert_eq!(qs[2]["choices"][0]["value"], "aeneas_lean4");
}

#[tokio::test]
async fn openai_decisions_refusal_limits_and_missing_key_error() {
    let dir = tempfile::tempdir().unwrap();
    let key_file = write_key_file(&dir, "openai_api_key", "mock-refusal-test");

    // 1. Per-question refusal surfaces as DecideError::ModelRefusal.
    let app = Router::new().route(
        "/v1/decisions",
        post(|| async {
            let mut env = openai_ok_envelope();
            env["answers"][0] = json!({ "type": "refusal", "name": "is_pure" });
            Json(env)
        }),
    );
    let addr = spawn_router(app).await;
    let provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{addr}/v1/decisions"),
        api_key_file: Some(key_file.clone()),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();
    match provider.decide(&sample_request()).await.unwrap_err() {
        DecideError::ModelRefusal { provider, question } => {
            assert_eq!(provider, "openai");
            assert_eq!(question, "is_pure");
        }
        other => panic!("expected ModelRefusal, got {other:?}"),
    }

    // 2. Rubric > 10 levels rejected in preflight.
    let mut too_many = sample_request();
    too_many.questions.insert(
        "big_rubric".into(),
        DecisionQuestion::Rubric {
            instructions: "Too many levels".into(),
            levels: (0..11).map(|i| format!("Level {i}")).collect(),
        },
    );
    assert!(matches!(
        provider.preflight(&too_many),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("10 levels")
    ));

    // 3. Questions > 400 rejected in preflight.
    let mut q401 = BTreeMap::new();
    for i in 0..401 {
        q401.insert(
            format!("q{i}"),
            DecisionQuestion::Boolean {
                instructions: "ok?".into(),
                true_description: None,
                false_description: None,
            },
        );
    }
    let req401 = DecisionRequest {
        blocks: sample_request().blocks,
        questions: q401,
        render_format: None,
    };
    assert!(matches!(
        provider.preflight(&req401),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("400 questions")
    ));

    // 4. Document modality rejected in preflight.
    let doc_req = DecisionRequest {
        blocks: vec![InputBlock::Document {
            label: None,
            mime_type: "application/pdf".into(),
            source: MediaSource::Base64 {
                data: "JVBERi0xLjQ=".into(),
            },
        }],
        questions: sample_request().questions,
        render_format: None,
    };
    assert!(matches!(
        provider.preflight(&doc_req),
        Err(DecideError::UnsupportedModality { .. })
    ));

    // 5. Missing credentials on custom endpoint produces actionable error (no leak).
    let custom = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{addr}/v1/decisions"),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();
    match custom.preflight(&sample_request()).unwrap_err() {
        DecideError::MissingCredentials { detail, .. } => {
            assert!(detail.contains("openai_api_key") && detail.contains("OPENAI_API_KEY"), "{detail}");
            assert!(detail.contains("openai_compat"), "{detail}");
            assert!(detail.contains("fixture"), "{detail}");
        }
        other => panic!("expected MissingCredentials, got {other:?}"),
    }

    // 6. Quota 429 maps cleanly.
    let app_429 = Router::new().route(
        "/v1/decisions",
        post(|| async { (StatusCode::TOO_MANY_REQUESTS, "rate limited") }),
    );
    let addr_429 = spawn_router(app_429).await;
    let p429 = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{addr_429}/v1/decisions"),
        api_key_file: Some(key_file),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p429.decide(&sample_request()).await.unwrap_err(),
        DecideError::QuotaOrBilling { status: 429, .. }
    ));
}

#[tokio::test]
async fn decide_many_preflights_all_before_spending_any_gemini_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let gem_key = write_key_file(&dir, "gemini_api_key", "gem-test-key");
    let gem_hits = Arc::new(AtomicUsize::new(0));
    let gem_hits_srv = Arc::clone(&gem_hits);

    let gem_app = Router::new().route(
        "/v1beta/decisions",
        post(move |State(hits): State<Arc<AtomicUsize>>| async move {
            hits.fetch_add(1, Ordering::SeqCst);
            Json(gemini_ok_envelope(0.92, 0.90))
        }),
    );
    let gem_addr = spawn_router(gem_app.with_state(gem_hits_srv)).await;

    let gem = Arc::new(
        GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            profile_name: "gemini".into(),
            endpoint: format!("http://{gem_addr}/v1beta/decisions"),
            api_key_file: Some(gem_key),
            ..GeminiDecisionsConfig::default()
        })
        .unwrap(),
    );
    // OpenAI missing key file -> preflight MUST refuse before hitting Gemini!
    let missing_oai_key = dir.path().join("does_not_exist_openai_key");
    let oai = Arc::new(
        OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            profile_name: "openai".into(),
            endpoint: "https://api.openai.com/v1/decisions".into(),
            api_key_file: Some(missing_oai_key),
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap(),
    );

    let err = decide_many(vec![gem.clone(), oai], &sample_request())
        .await
        .unwrap_err();
    assert!(matches!(err, DecideError::MissingCredentials { ref provider, .. } if provider == "openai"));
    assert_eq!(gem_hits.load(Ordering::SeqCst), 0, "gemini must NOT be called when openai preflight fails");
    assert_eq!(gem.budget_guard().snapshot().total_tokens_used, 0);
}

#[tokio::test]
async fn decide_many_compares_gemini_and_openai_agreement_and_divergence() {
    let dir = tempfile::tempdir().unwrap();
    let gem_key = write_key_file(&dir, "gemini_api_key", "gem-test-key");
    let oai_key = write_key_file(&dir, "openai_api_key", "oai-test-key");

    let gem_app = Router::new().route(
        "/v1beta/decisions",
        post(|| async { Json(gemini_ok_envelope(0.91, 0.25)) }), // is_pure=true, route=tests_only
    );
    let oai_app = Router::new().route(
        "/v1/decisions",
        post(|| async { Json(openai_ok_envelope()) }), // is_pure=true (0.94), route=aeneas_lean4
    );
    let gem_addr = spawn_router(gem_app).await;
    let oai_addr = spawn_router(oai_app).await;

    let gem = Arc::new(
        GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            profile_name: "gemini".into(),
            endpoint: format!("http://{gem_addr}/v1beta/decisions"),
            api_key_file: Some(gem_key),
            ..GeminiDecisionsConfig::default()
        })
        .unwrap(),
    );
    let oai = Arc::new(
        OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            profile_name: "openai".into(),
            endpoint: format!("http://{oai_addr}/v1/decisions"),
            api_key_file: Some(oai_key),
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap(),
    );

    let multi = decide_many(vec![gem, oai], &sample_request()).await.unwrap();
    assert_eq!(multi.profile_order, vec!["gemini", "openai"]);
    assert_eq!(multi.summary.profiles_compared, 2);
    assert_eq!(multi.summary.questions_total, 3);
    // is_pure agreed true, roi agreed top_level=2, route disagreed (tests_only vs aeneas_lean4).
    assert_eq!(multi.summary.unanimous_count, 2);
    assert_eq!(multi.summary.total_input_tokens, 920);
    assert_eq!(multi.summary.total_output_tokens, 0);

    match &multi.comparisons["is_pure"] {
        QuestionComparison::Boolean {
            unanimous,
            pair_verdict,
            ..
        } => {
            assert!(*unanimous);
            assert_eq!(*pair_verdict, Some(PairVerdictWire::AgreedTrue));
        }
        other => panic!("expected Boolean comparison, got {other:?}"),
    }
    match &multi.comparisons["route"] {
        QuestionComparison::Choice {
            selected,
            unanimous,
            ..
        } => {
            assert!(!*unanimous);
            assert_eq!(selected["gemini"], "tests_only");
            assert_eq!(selected["openai"], "aeneas_lean4");
        }
        other => panic!("expected Choice comparison, got {other:?}"),
    }

    // Also test implicit "openai" profile appears in DecisionRegistry.
    let reg = DecisionRegistry::from_config(&DecideConfig::default(), None).unwrap();
    assert!(reg.profile_names().contains(&"gemini"));
    assert!(reg.profile_names().contains(&"openai"));
    assert!(reg.profile_names().contains(&"fixture"));
    // Smoke test fixture pairing via DecisionRegistry::decide_many.
    let mut cfg = DecideConfig::default();
    cfg.providers.insert(
        "fix_b".into(),
        ProviderProfileConfig {
            kind: brain_decide::ProviderKind::Fixture,
            ..ProviderProfileConfig::default()
        },
    );
    let _f = FixtureProvider::new("fixture");
    let reg2 = DecisionRegistry::from_config(&cfg, None).unwrap();
    let res2 = reg2
        .decide_many(&["fixture".into(), "fix_b".into()], &sample_request())
        .await
        .unwrap();
    assert_eq!(res2.summary.profiles_compared, 2);

    // Pair consensus kernel spot checks.
    assert_eq!(
        brain_decide::adjudicate_boolean_pair(9000, 8500, 2500),
        Ok(PairVerdict::AgreedTrue)
    );
    assert_eq!(
        brain_decide::adjudicate_boolean_pair(1000, 2000, 2500),
        Ok(PairVerdict::AgreedFalse)
    );
    assert_eq!(
        brain_decide::adjudicate_boolean_pair(9000, 4000, 2500),
        Ok(PairVerdict::Divergent)
    );
    assert_eq!(brain_decide::adjudicate_boolean_pair(10_001, 5000, 2500), Err(1));
}
