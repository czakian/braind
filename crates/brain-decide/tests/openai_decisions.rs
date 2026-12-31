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
            kind: Some(brain_decide::ProviderKind::Fixture),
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

#[tokio::test]
async fn openai_decisions_sanitizes_echoed_secret_in_responses_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "mock-echo-secret-98765";
    let key_file = write_key_file(&dir, "openai_api_key", secret);

    let cases: Vec<(&str, Value)> = vec![
        (
            "bad_name",
            json!({
                "model": "gpt-6-luna",
                "answers": [
                    { "type": "predicate", "name": format!("bad-{secret}"), "probability": 0.9 },
                    { "type": "score", "name": "roi", "score": 1.0, "probabilities": [{ "value": 0, "probability": 0.0 }, { "value": 1, "probability": 1.0 }, { "value": 2, "probability": 0.0 }], "confidence": 1.0 },
                    { "type": "choice", "name": "route", "choice": "aeneas_lean4", "probabilities": [{ "value": "aeneas_lean4", "probability": 1.0 }, { "value": "tests_only", "probability": 0.0 }], "confidence": 1.0 }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }),
        ),
        (
            "bad_type",
            json!({
                "model": "gpt-6-luna",
                "answers": [
                    { "type": format!("weird-{secret}"), "name": "is_pure", "probability": 0.9 },
                    { "type": "score", "name": "roi", "score": 1.0, "probabilities": [{ "value": 0, "probability": 0.0 }, { "value": 1, "probability": 1.0 }, { "value": 2, "probability": 0.0 }], "confidence": 1.0 },
                    { "type": "choice", "name": "route", "choice": "aeneas_lean4", "probabilities": [{ "value": "aeneas_lean4", "probability": 1.0 }, { "value": "tests_only", "probability": 0.0 }], "confidence": 1.0 }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }),
        ),
        (
            "bad_choice",
            json!({
                "model": "gpt-6-luna",
                "answers": [
                    { "type": "predicate", "name": "is_pure", "probability": 0.9 },
                    { "type": "score", "name": "roi", "score": 1.0, "probabilities": [{ "value": 0, "probability": 0.0 }, { "value": 1, "probability": 1.0 }, { "value": 2, "probability": 0.0 }], "confidence": 1.0 },
                    { "type": "choice", "name": "route", "choice": secret, "probabilities": [{ "value": "aeneas_lean4", "probability": 1.0 }, { "value": "tests_only", "probability": 0.0 }], "confidence": 1.0 }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }),
        ),
        (
            "bad_prob_key",
            json!({
                "model": "gpt-6-luna",
                "answers": [
                    { "type": "predicate", "name": "is_pure", "probability": 0.9 },
                    { "type": "score", "name": "roi", "score": 1.0, "probabilities": [{ "value": 0, "probability": 0.0 }, { "value": 1, "probability": 1.0 }, { "value": 2, "probability": 0.0 }], "confidence": 1.0 },
                    { "type": "choice", "name": "route", "choice": "aeneas_lean4", "probabilities": [{ "value": secret, "probability": 0.5 }, { "value": "aeneas_lean4", "probability": 0.5 }], "confidence": 0.5 }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }),
        ),
        (
            "echoed_model",
            {
                let mut ok = openai_ok_envelope();
                ok["model"] = json!(secret);
                ok
            },
        ),
    ];

    for (label, payload) in cases {
        let p_clone = payload.clone();
        let app = Router::new().route(
            "/v1/decisions",
            post(move || {
                let v = p_clone.clone();
                async move { Json(v) }
            }),
        );
        let addr = spawn_router(app).await;
        let provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            endpoint: format!("http://{addr}/v1/decisions"),
            api_key_file: Some(key_file.clone()),
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap();
        let err = provider.decide(&sample_request()).await.unwrap_err().to_string();
        assert!(!err.contains(secret), "case {label} leaked secret in error: {err}");
    }
}

#[tokio::test]
async fn decide_many_prepare_rolls_back_shared_budget_and_blocks_bad_endpoint_or_compat_key() {
    use brain_decide::{OpenAiCompatConfig, OpenAiCompatProvider};
    let dir = tempfile::tempdir().unwrap();
    let gem_key = write_key_file(&dir, "gemini_api_key", "mock-gem-key");
    let oai_key = write_key_file(&dir, "openai_api_key", "mock-oai-key");
    let gem_hits = Arc::new(AtomicUsize::new(0));
    let gem_hits_srv = Arc::clone(&gem_hits);
    let gem_app = Router::new().route(
        "/v1beta/decisions",
        post(move |State(h): State<Arc<AtomicUsize>>| async move {
            h.fetch_add(1, Ordering::SeqCst);
            Json(gemini_ok_envelope(0.9, 0.9))
        }),
    );
    let gem_addr = spawn_router(gem_app.with_state(gem_hits_srv)).await;

    let oai_hits = Arc::new(AtomicUsize::new(0));
    let oai_hits_srv = Arc::clone(&oai_hits);
    let oai_app = Router::new().route(
        "/v1/decisions",
        post(move |State(h): State<Arc<AtomicUsize>>| async move {
            h.fetch_add(1, Ordering::SeqCst);
            Json(openai_ok_envelope())
        }),
    );
    let oai_addr = spawn_router(oai_app.with_state(oai_hits_srv)).await;

    let mk_gem = || {
        Arc::new(
            GeminiDecisionsProvider::new(GeminiDecisionsConfig {
                profile_name: "gemini".into(),
                endpoint: format!("http://{gem_addr}/v1beta/decisions"),
                api_key_file: Some(gem_key.clone()),
                ..GeminiDecisionsConfig::default()
            })
            .unwrap(),
        )
    };

    // 1. Invalid endpoint on second provider -> 0 hits & 0 tokens on Gemini.
    let gem1 = mk_gem();
    let bad_ep = Arc::new(
        OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            profile_name: "openai".into(),
            endpoint: "not-a-valid-url".into(),
            api_key_file: Some(oai_key.clone()),
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap(),
    );
    let err = decide_many(vec![gem1.clone(), bad_ep], &sample_request())
        .await
        .unwrap_err();
    assert!(matches!(err, DecideError::Config(_)), "{err:?}");
    assert_eq!(gem_hits.load(Ordering::SeqCst), 0);
    assert_eq!(gem1.budget_guard().snapshot().rpm_used, 0);
    assert_eq!(gem1.budget_guard().snapshot().rpd_used, 0);
    assert_eq!(gem1.budget_guard().snapshot().total_tokens_used, 0);

    // 2. Explicitly configured missing key file on OpenAiCompat -> MissingCredentials & 0 hits.
    let gem2 = mk_gem();
    let compat_missing = Arc::new(
        OpenAiCompatProvider::new(OpenAiCompatConfig {
            profile_name: "local_auth".into(),
            base_url: format!("http://{oai_addr}/v1"),
            api_key_file: Some(dir.path().join("missing_compat_key")),
            api_key_env: None,
            ..OpenAiCompatConfig::default()
        })
        .unwrap(),
    );
    let err = decide_many(vec![gem2.clone(), compat_missing], &sample_request())
        .await
        .unwrap_err();
    assert!(matches!(err, DecideError::MissingCredentials { .. }), "{err:?}");
    assert_eq!(gem_hits.load(Ordering::SeqCst), 0);
    assert_eq!(gem2.budget_guard().snapshot().total_tokens_used, 0);

    // 3. Exhausted budget on second provider -> 0 hits & Gemini reservation rolled back.
    let gem3 = mk_gem();
    let tiny_oai = Arc::new(
        OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            profile_name: "openai".into(),
            endpoint: format!("http://{oai_addr}/v1/decisions"),
            api_key_file: Some(oai_key.clone()),
            budget: BudgetLimits {
                max_rpm: 1,
                max_tpm: 10,
                max_rpd: 1,
                max_total_tokens: 10,
            },
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap(),
    );
    let err = decide_many(vec![gem3.clone(), tiny_oai], &sample_request())
        .await
        .unwrap_err();
    assert!(matches!(err, DecideError::BudgetExceeded(_)), "{err:?}");
    assert_eq!(gem_hits.load(Ordering::SeqCst), 0);
    assert_eq!(gem3.budget_guard().snapshot().rpm_used, 0);
    assert_eq!(gem3.budget_guard().snapshot().rpd_used, 0);
    assert_eq!(gem3.budget_guard().snapshot().total_tokens_used, 0);

    // 4. Shared BudgetGuard fitting 1 call (max_rpm: 1) rejects 2nd provider and rolls back 1st.
    let shared_limits = BudgetLimits {
        max_rpm: 1,
        max_tpm: 50_000,
        max_rpd: 10,
        max_total_tokens: 50_000,
    };
    let shared = Arc::new(brain_decide::BudgetGuard::new(shared_limits));
    let g_shared = Arc::new(
        GeminiDecisionsProvider::with_shared_budget(
            GeminiDecisionsConfig {
                profile_name: "gemini".into(),
                endpoint: format!("http://{gem_addr}/v1beta/decisions"),
                api_key_file: Some(gem_key),
                budget: shared_limits,
                ..GeminiDecisionsConfig::default()
            },
            Arc::clone(&shared),
        )
        .unwrap(),
    );
    let o_shared = Arc::new(
        OpenAiDecisionsProvider::with_shared_budget(
            OpenAiDecisionsConfig {
                profile_name: "openai".into(),
                endpoint: format!("http://{oai_addr}/v1/decisions"),
                api_key_file: Some(oai_key),
                budget: shared_limits,
                ..OpenAiDecisionsConfig::default()
            },
            Arc::clone(&shared),
        )
        .unwrap(),
    );
    let err = decide_many(vec![g_shared, o_shared], &sample_request())
        .await
        .unwrap_err();
    assert!(matches!(err, DecideError::BudgetExceeded(_)), "{err:?}");
    let snap = shared.snapshot();
    assert_eq!(snap.rpm_used, 0);
    assert_eq!(snap.tpm_used, 0);
    assert_eq!(snap.rpd_used, 0);
    assert_eq!(snap.total_tokens_used, 0);
    assert_eq!(gem_hits.load(Ordering::SeqCst), 0);
    assert_eq!(oai_hits.load(Ordering::SeqCst), 0);

    // 5. Genuinely unauthenticated local OpenAiCompat (neither file nor env set) still passes preflight.
    let compat_open = OpenAiCompatProvider::new(OpenAiCompatConfig {
        profile_name: "local_open".into(),
        base_url: format!("http://{oai_addr}/v1"),
        api_key_file: None,
        api_key_env: None,
        ..OpenAiCompatConfig::default()
    })
    .unwrap();
    compat_open.preflight(&sample_request()).unwrap();
}

#[tokio::test]
async fn decide_many_rejects_malformed_responses_and_preserves_boolean_threshold() {
    use async_trait::async_trait;
    use brain_decide::{prob_to_bps, DecisionResponse, DecisionUsage, RenderFormat};

    struct StubProvider {
        name: &'static str,
        resp: DecisionResponse,
    }
    #[async_trait]
    impl DecisionProvider for StubProvider {
        fn name(&self) -> &str {
            self.name
        }
        fn model(&self) -> &str {
            "stub"
        }
        fn capabilities(&self) -> brain_decide::ProviderCapabilities {
            brain_decide::ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        async fn decide(&self, _req: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
            Ok(self.resp.clone())
        }
    }

    let req = DecisionRequest {
        blocks: sample_request().blocks,
        questions: [(
            "q".into(),
            DecisionQuestion::Boolean {
                instructions: "ok?".into(),
                true_description: None,
                false_description: None,
            },
        )]
        .into_iter()
        .collect(),
        render_format: None,
    };

    let make_bool_resp = |name: &str, p: f64| DecisionResponse {
        provider: name.into(),
        model: "stub".into(),
        calibration: CalibrationKind::DeterministicFixture,
        render_format: RenderFormat::StructuredXml,
        input_digest: req.input_digest(),
        answers: [(
            "q".into(),
            DecisionAnswer::Boolean {
                probability: p,
                answer: p >= 0.5,
                confidence: p.max(1.0 - p),
            },
        )]
        .into_iter()
        .collect(),
        usage: DecisionUsage::default(),
    };

    // Threshold-preserving bps checks (Codex finding 4).
    assert_eq!(prob_to_bps(0.49999), 4_999);
    assert_eq!(prob_to_bps(0.50000), 5_000);

    for (pa, pb, exp_unanimous, exp_verdict) in [
        (0.49999, 0.49999, true, PairVerdictWire::AgreedFalse),
        (0.49999, 0.50000, false, PairVerdictWire::Divergent),
        (0.50000, 0.50000, true, PairVerdictWire::AgreedTrue),
        (0.50000, 0.75000, true, PairVerdictWire::AgreedTrue),
        (0.50000, 0.75010, true, PairVerdictWire::Divergent),
    ] {
        let a: Arc<dyn DecisionProvider> = Arc::new(StubProvider {
            name: "a",
            resp: make_bool_resp("a", pa),
        });
        let b: Arc<dyn DecisionProvider> = Arc::new(StubProvider {
            name: "b",
            resp: make_bool_resp("b", pb),
        });
        let multi = decide_many(vec![a, b], &req).await.unwrap();
        match &multi.comparisons["q"] {
            QuestionComparison::Boolean {
                unanimous,
                pair_verdict,
                ..
            } => {
                assert_eq!(*unanimous, exp_unanimous, "({pa}, {pb})");
                assert_eq!(*pair_verdict, Some(exp_verdict), "({pa}, {pb})");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    // Malformed responses across 2 and 3 providers return ProviderWire without panicking (finding 3).
    let good = |n: &'static str| -> Arc<dyn DecisionProvider> {
        Arc::new(StubProvider {
            name: n,
            resp: make_bool_resp(n, 0.8),
        })
    };
    let mut wrong_id = make_bool_resp("b", 0.8);
    wrong_id.provider = "a".into();
    assert!(matches!(
        decide_many(
            vec![good("a"), Arc::new(StubProvider { name: "b", resp: wrong_id })],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));

    let mut wrong_digest = make_bool_resp("b", 0.8);
    wrong_digest.input_digest = "deadbeef".into();
    assert!(matches!(
        decide_many(
            vec![good("a"), Arc::new(StubProvider { name: "b", resp: wrong_digest })],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));

    let mut wrong_fmt = make_bool_resp("b", 0.8);
    wrong_fmt.render_format = RenderFormat::CanonicalJson;
    assert!(matches!(
        decide_many(
            vec![good("a"), Arc::new(StubProvider { name: "b", resp: wrong_fmt })],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));

    let mut missing_q = make_bool_resp("c", 0.8);
    missing_q.answers.clear();
    assert!(matches!(
        decide_many(
            vec![
                good("a"),
                good("b"),
                Arc::new(StubProvider { name: "c", resp: missing_q }),
            ],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));

    let mut wrong_variant = make_bool_resp("c", 0.8);
    wrong_variant.answers.insert(
        "q".into(),
        DecisionAnswer::Choice {
            selected: "x".into(),
            probabilities: [("x".into(), 0.5), ("y".into(), 0.5)].into_iter().collect(),
            confidence: 0.5,
        },
    );
    assert!(matches!(
        decide_many(
            vec![
                good("a"),
                good("b"),
                Arc::new(StubProvider { name: "c", resp: wrong_variant }),
            ],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));

    let mut nan_prob = make_bool_resp("b", 0.8);
    nan_prob.answers.insert(
        "q".into(),
        DecisionAnswer::Boolean {
            probability: f64::NAN,
            answer: false,
            confidence: 0.5,
        },
    );
    assert!(matches!(
        decide_many(
            vec![good("a"), Arc::new(StubProvider { name: "b", resp: nan_prob })],
            &req
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { .. }
    ));
}

#[tokio::test]
async fn openai_decisions_emits_native_input_json_enforces_bounds_and_normalizes_probs() {
    use brain_decide::RenderFormat;
    let dir = tempfile::tempdir().unwrap();
    let key_file = write_key_file(&dir, "openai_api_key", "mock-json-key");
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::<Value>::new()));
    let cap_clone = Arc::clone(&captured);

    let rounded_env = json!({
        "model": "gpt-6-luna",
        "answers": [
            {
                "type": "choice",
                "name": "pick",
                "choice": "a",
                "probabilities": [
                    { "value": "a", "probability": 0.333 },
                    { "value": "b", "probability": 0.333 },
                    { "value": "c", "probability": 0.333 }
                ],
                "confidence": 0.34
            },
            {
                "type": "score",
                "name": "roi",
                "score": 1.0,
                "probabilities": [
                    { "value": 0, "label": "Low", "probability": 0.333 },
                    { "value": 1, "label": "Mid", "probability": 0.333 },
                    { "value": 2, "label": "High", "probability": 0.333 }
                ],
                "confidence": 0.34
            }
        ],
        "usage": { "input_tokens": 120, "output_tokens": 0, "total_tokens": 120 }
    });
    let env_clone = rounded_env.clone();
    let app = Router::new().route(
        "/v1/decisions",
        post(move |Json(body): Json<Value>| {
            let cap = Arc::clone(&cap_clone);
            let env = env_clone.clone();
            async move {
                cap.lock().await.push(body);
                Json(env)
            }
        }),
    );
    let addr = spawn_router(app).await;
    let provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{addr}/v1/decisions"),
        api_key_file: Some(key_file.clone()),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();

    // Mixed input_text + input_json + input_image in one user message.
    let mixed_req = DecisionRequest {
        blocks: vec![
            InputBlock::Prose {
                role: None,
                title: None,
                text: "Evaluate the evidence.".into(),
            },
            InputBlock::Json {
                label: Some("order".into()),
                data: json!({ "charges": [49, 49] }),
            },
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Base64 {
                    data: "iVBORw0KGgo=".into(),
                },
            },
        ],
        questions: [
            (
                "pick".into(),
                DecisionQuestion::Choice {
                    instructions: "Pick one.".into(),
                    options: [
                        ("a".into(), "A".into()),
                        ("b".into(), "B".into()),
                        ("c".into(), "C".into()),
                    ]
                    .into_iter()
                    .collect(),
                },
            ),
            (
                "roi".into(),
                DecisionQuestion::Rubric {
                    instructions: "Rate ROI.".into(),
                    levels: vec!["Low".into(), "Mid".into(), "High".into()],
                },
            ),
        ]
        .into_iter()
        .collect(),
        render_format: Some(RenderFormat::StructuredXml),
    };
    let resp = provider.decide(&mixed_req).await.unwrap();
    match &resp.answers["pick"] {
        DecisionAnswer::Choice { probabilities, .. } => {
            let sum: f64 = probabilities.values().sum();
            assert!((sum - 1.0).abs() < 1e-9, "choice sum not normalized: {sum}");
        }
        other => panic!("expected Choice, got {other:?}"),
    }
    match &resp.answers["roi"] {
        DecisionAnswer::Rubric {
            probabilities,
            expected_score,
            ..
        } => {
            let sum: f64 = probabilities.values().sum();
            assert!((sum - 1.0).abs() < 1e-9, "rubric sum not normalized: {sum}");
            assert!((*expected_score - 1.0).abs() < 1e-9, "expected_score={expected_score}");
        }
        other => panic!("expected Rubric, got {other:?}"),
    }

    // Also confirm CanonicalJson emits native input_json array of objects.
    let canon_req = DecisionRequest {
        blocks: vec![
            InputBlock::Prose {
                role: None,
                title: None,
                text: "First".into(),
            },
            InputBlock::Prose {
                role: None,
                title: None,
                text: "Second".into(),
            },
        ],
        questions: mixed_req.questions.clone(),
        render_format: Some(RenderFormat::CanonicalJson),
    };
    provider.decide(&canon_req).await.unwrap();

    let sent = captured.lock().await;
    let parts0 = sent[0]["input"][0]["content"].as_array().unwrap();
    assert!(parts0.iter().any(|p| p["type"] == "input_text"));
    assert!(parts0
        .iter()
        .any(|p| p["type"] == "input_json" && p["data"]["charges"] == json!([49, 49])));
    assert!(parts0.iter().any(|p| p["type"] == "input_image"));
    let parts1 = sent[1]["input"][0]["content"].as_array().unwrap();
    assert_eq!(parts1[0]["type"], "input_json");
    assert!(parts1[0]["data"].is_array());

    // Bounds checks: depth > 32 and size > 256 KiB rejected in preflight.
    let mut deep = json!({});
    for _ in 0..33 {
        deep = json!({ "nested": deep });
    }
    let deep_req = DecisionRequest {
        blocks: vec![InputBlock::Json {
            label: None,
            data: deep,
        }],
        questions: mixed_req.questions.clone(),
        render_format: None,
    };
    assert!(matches!(
        provider.preflight(&deep_req),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("32")
    ));

    let big_req = DecisionRequest {
        blocks: vec![InputBlock::Json {
            label: None,
            data: json!({ "blob": "x".repeat(262_200) }),
        }],
        questions: mixed_req.questions.clone(),
        render_format: None,
    };
    assert!(matches!(
        provider.preflight(&big_req),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("262144")
    ));

    // Invalid sum (0.80) still fails ProviderWire.
    let bad_sum_app = Router::new().route(
        "/v1/decisions",
        post(|| async {
            Json(json!({
                "model": "gpt-6-luna",
                "answers": [
                    {
                        "type": "choice",
                        "name": "pick",
                        "choice": "a",
                        "probabilities": [
                            { "value": "a", "probability": 0.4 },
                            { "value": "b", "probability": 0.2 },
                            { "value": "c", "probability": 0.2 }
                        ],
                        "confidence": 0.4
                    },
                    {
                        "type": "score",
                        "name": "roi",
                        "score": 1.0,
                        "probabilities": [
                            { "value": 0, "probability": 0.0 },
                            { "value": 1, "probability": 1.0 },
                            { "value": 2, "probability": 0.0 }
                        ],
                        "confidence": 1.0
                    }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }))
        }),
    );
    let bad_addr = spawn_router(bad_sum_app).await;
    let p_bad = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: format!("http://{bad_addr}/v1/decisions"),
        api_key_file: Some(key_file),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p_bad.decide(&mixed_req).await.unwrap_err(),
        DecideError::ProviderWire { .. }
    ));
}

#[tokio::test]
async fn turn2_regressions_two_phase_preflight_malformed_usage_part_cap_and_overflow() {
    use async_trait::async_trait;
    use brain_decide::{BudgetGuard, DecisionResponse, DecisionUsage, RenderFormat};

    // 1. Two-phase preflight: provider #2 MUST observe ZERO reservations on
    //    provider #1's guard during its own preflight().
    struct InspectFirstGuardProvider {
        guard: Arc<BudgetGuard>,
        observed_zero: Arc<std::sync::atomic::AtomicBool>,
    }
    #[async_trait]
    impl DecisionProvider for InspectFirstGuardProvider {
        fn name(&self) -> &str {
            "inspector"
        }
        fn model(&self) -> &str {
            "stub"
        }
        fn capabilities(&self) -> brain_decide::ProviderCapabilities {
            brain_decide::ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        fn preflight(&self, _req: &DecisionRequest) -> brain_decide::Result<()> {
            let snap = self.guard.snapshot();
            self.observed_zero.store(
                snap.rpm_used == 0
                    && snap.tpm_used == 0
                    && snap.rpd_used == 0
                    && snap.total_tokens_used == 0,
                Ordering::SeqCst,
            );
            Err(DecideError::MissingCredentials {
                provider: "inspector".into(),
                detail: "deliberate preflight failure".into(),
            })
        }
        async fn decide(&self, _req: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
            panic!("must never be dispatched")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let gem_key = write_key_file(&dir, "gemini_api_key", "mock-gem");
    let gem = Arc::new(
        GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            profile_name: "gemini".into(),
            endpoint: "http://127.0.0.1:1/v1beta/decisions".into(),
            api_key_file: Some(gem_key),
            ..GeminiDecisionsConfig::default()
        })
        .unwrap(),
    );
    let observed_zero = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let inspector = Arc::new(InspectFirstGuardProvider {
        guard: gem.budget_arc(),
        observed_zero: Arc::clone(&observed_zero),
    });
    assert!(matches!(
        decide_many(vec![gem.clone(), inspector], &sample_request())
            .await
            .unwrap_err(),
        DecideError::MissingCredentials { .. }
    ));
    assert!(
        observed_zero.load(Ordering::SeqCst),
        "provider #2 observed a reservation on provider #1 during preflight()"
    );

    // 2. Malformed OpenAI responses with usable token counts above reservation
    //    must reconcile those counts before returning ProviderWire.
    let oai_key = write_key_file(&dir, "openai_api_key", "mock-usage-key");
    let malformed_cases = vec![
        (
            "bad_answers_container",
            json!({
                "model": "gpt-6-luna",
                "answers": { "not": "an array" },
                "usage": { "input_tokens": 9999, "output_tokens": 0, "total_tokens": 9999 }
            }),
        ),
        (
            "bad_output_tokens_sibling",
            json!({
                "model": "gpt-6-luna",
                "answers": [],
                "usage": { "input_tokens": 9999, "output_tokens": "oops", "total_tokens": 9999 }
            }),
        ),
        (
            "bad_cache_details",
            json!({
                "model": "gpt-6-luna",
                "answers": [],
                "usage": {
                    "input_tokens": 9999,
                    "output_tokens": 0,
                    "total_tokens": 9999,
                    "input_tokens_details": { "cached_tokens": "bad" }
                }
            }),
        ),
    ];
    for (label, body) in malformed_cases {
        let b_clone = body.clone();
        let app = Router::new().route(
            "/v1/decisions",
            post(move || {
                let v = b_clone.clone();
                async move { Json(v) }
            }),
        );
        let addr = spawn_router(app).await;
        let provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
            endpoint: format!("http://{addr}/v1/decisions"),
            api_key_file: Some(oai_key.clone()),
            ..OpenAiDecisionsConfig::default()
        })
        .unwrap();
        assert!(
            matches!(
                provider.decide(&sample_request()).await.unwrap_err(),
                DecideError::ProviderWire { .. }
            ),
            "case {label} should fail ProviderWire"
        );
        assert_eq!(
            provider.budget_guard().snapshot().total_tokens_used,
            9999,
            "case {label} dropped usable reported token usage"
        );
    }

    // 3. Content-part cap: 16,384 passes preflight; 16,385 and mixed >16,384 fail.
    let cap_provider = OpenAiDecisionsProvider::new(OpenAiDecisionsConfig {
        endpoint: "http://127.0.0.1:1/v1/decisions".into(),
        api_key_file: Some(oai_key.clone()),
        ..OpenAiDecisionsConfig::default()
    })
    .unwrap();
    let q_only: BTreeMap<String, DecisionQuestion> = [(
        "q".into(),
        DecisionQuestion::Boolean {
            instructions: "ok?".into(),
            true_description: None,
            false_description: None,
        },
    )]
    .into_iter()
    .collect();
    let mk_json_req = |count: usize, with_caption_on_first: bool| DecisionRequest {
        blocks: (0..count)
            .map(|i| InputBlock::Json {
                label: if with_caption_on_first && i == 0 {
                    Some("cap".into())
                } else {
                    None
                },
                data: json!({}),
            })
            .collect(),
        questions: q_only.clone(),
        render_format: Some(RenderFormat::StructuredXml),
    };
    assert!(cap_provider.preflight(&mk_json_req(16_384, false)).is_ok());
    assert!(matches!(
        cap_provider.preflight(&mk_json_req(16_385, false)),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("16384")
    ));
    // Caption on first JSON block creates an extra Text part -> 16,385 total parts.
    assert!(matches!(
        cap_provider.preflight(&mk_json_req(16_384, true)),
        Err(DecideError::InvalidRequest(ref m)) if m.contains("16384")
    ));

    // 4. Token aggregation overflow in decide_many returns ProviderWire cleanly.
    struct UsageStub {
        name: &'static str,
        in_tok: u64,
        out_tok: u64,
    }
    #[async_trait]
    impl DecisionProvider for UsageStub {
        fn name(&self) -> &str {
            self.name
        }
        fn model(&self) -> &str {
            "stub"
        }
        fn capabilities(&self) -> brain_decide::ProviderCapabilities {
            brain_decide::ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        async fn decide(&self, req: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
            Ok(DecisionResponse {
                provider: self.name.into(),
                model: "stub".into(),
                calibration: CalibrationKind::DeterministicFixture,
                render_format: req.render_format.unwrap_or_default(),
                input_digest: req.input_digest(),
                answers: [(
                    "q".into(),
                    DecisionAnswer::Boolean {
                        probability: 0.9,
                        answer: true,
                        confidence: 0.9,
                    },
                )]
                .into_iter()
                .collect(),
                usage: DecisionUsage {
                    input_tokens: self.in_tok,
                    output_tokens: self.out_tok,
                    latency_ms: 0,
                },
            })
        }
    }
    let req_small = mk_json_req(1, false);
    assert!(matches!(
        decide_many(
            vec![
                Arc::new(UsageStub { name: "a", in_tok: u64::MAX, out_tok: 0 }),
                Arc::new(UsageStub { name: "b", in_tok: 1, out_tok: 0 }),
            ],
            &req_small
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { ref detail, .. } if detail.contains("input_tokens")
    ));
    assert!(matches!(
        decide_many(
            vec![
                Arc::new(UsageStub { name: "a", in_tok: 0, out_tok: u64::MAX }),
                Arc::new(UsageStub { name: "b", in_tok: 0, out_tok: 1 }),
            ],
            &req_small
        )
        .await
        .unwrap_err(),
        DecideError::ProviderWire { ref detail, .. } if detail.contains("output_tokens")
    ));
}
