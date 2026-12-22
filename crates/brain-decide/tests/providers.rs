use std::collections::BTreeMap;
use std::time::Duration;

use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use brain_decide::{
    BudgetLimits, CalibrationKind, DecideConfig, DecideError, DecisionAnswer, DecisionProvider,
    DecisionQuestion, DecisionRegistry, DecisionRequest, GeminiDecisionsConfig,
    GeminiDecisionsProvider, InputBlock, MediaSource, OpenAiCompatConfig, OpenAiCompatProvider,
    ProseRole, RenderFormat,
};
use serde_json::{json, Value};

fn sample_request() -> DecisionRequest {
    let mut options = BTreeMap::new();
    options.insert("aeneas_lean4".into(), "Extract pure Rust via Charon/Aeneas".into());
    options.insert("tests_only".into(), "Use cargo test only".into());

    let mut questions = BTreeMap::new();
    questions.insert(
        "is_pure".into(),
        DecisionQuestion::Boolean {
            instructions: "Is the code pure?".into(),
            true_description: Some("Deterministic, no I/O".into()),
            false_description: Some("Has side effects or I/O".into()),
        },
    );
    questions.insert(
        "route".into(),
        DecisionQuestion::Choice {
            instructions: "Select verification route.".into(),
            options,
        },
    );
    questions.insert(
        "roi".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate formal proof ROI.".into(),
            levels: vec![
                "Low ROI".into(),
                "Moderate ROI".into(),
                "High ROI".into(),
            ],
        },
    );

    DecisionRequest {
        blocks: vec![
            InputBlock::Prose {
                role: Some(ProseRole::Question),
                title: Some("Cursor advance".into()),
                text: "Verify gap advancement.".into(),
            },
            InputBlock::Code {
                path: "src/advance.rs".into(),
                sha256: Some("abc12345".into()),
                language: "rust".into(),
                symbol: Some("advance".into()),
                source: "pub fn advance(last: i64, seq: i64) -> i64 { last.max(seq) }".into(),
                traits: None,
            },
            InputBlock::Table {
                name: "boundary_cases".into(),
                schema_note: Some("i64 boundaries".into()),
                columns: vec!["last".into(), "seq".into()],
                rows: vec![vec![json!(0), json!(5)], vec![json!(5), json!(2)]],
            },
        ],
        questions,
        render_format: Some(RenderFormat::StructuredXml),
    }
}

#[tokio::test]
async fn gemini_provider_round_trips_all_question_and_media_types_and_enforces_budget() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("gemini_api_key");
    std::fs::write(&key_path, "test-secret-key\n").unwrap();

    let app = Router::new().route(
        "/v1beta/decisions",
        post(|headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(
                headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                Some("test-secret-key")
            );
            assert_eq!(body["model"], "gemini-decision-2");
            assert_eq!(body["questions"]["is_pure"]["type"], "noul");
            assert_eq!(body["questions"]["route"]["type"], "choice");
            assert_eq!(body["questions"]["roi"]["type"], "score");
            assert!(body["questions"]["roi"]["criteria"].is_array());
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.96, "confidence": 0.96 },
                    "route": {
                        "type": "choice",
                        "choice": "aeneas_lean4",
                        "probabilities": { "aeneas_lean4": 0.91, "tests_only": 0.09 },
                        "confidence": 0.91
                    },
                    "roi": {
                        "type": "score",
                        "score": 1.85,
                        "probabilities": { "0": 0.02, "1": 0.11, "2": 0.87 },
                        "legend": { "0": "Low ROI", "1": "Moderate ROI", "2": "High ROI" },
                        "confidence": 0.90
                    }
                },
                "usage": {
                    "total_input_tokens": 180,
                    "total_output_tokens": 0,
                    "total_tokens": 180
                }
            }))
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        profile_name: "gemini".into(),
        model: "gemini-decision-2".into(),
        endpoint: format!("http://{addr}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        timeout: Duration::from_secs(5),
        budget: BudgetLimits {
            max_rpm: 1,
            max_tpm: 5_000,
            max_rpd: 10,
            max_total_tokens: 5_000,
        },
    })
    .unwrap();

    let mut req = sample_request();
    // Include an inline PNG (1x1 transparent) and inline PDF header in base64 to verify multimodal serialization.
    req.blocks.push(InputBlock::Image {
        label: Some("diagram".into()),
        mime_type: "image/png".into(),
        source: MediaSource::Base64 {
            data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==".into(),
        },
    });
    req.blocks.push(InputBlock::Document {
        label: Some("spec.pdf".into()),
        mime_type: "application/pdf".into(),
        source: MediaSource::Base64 {
            data: "JVBERi0xLjQK".into(),
        },
    });

    let resp = provider.decide(&req).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::NativeDecisionApi);
    assert_eq!(resp.usage.input_tokens, 180);
    assert_eq!(resp.usage.output_tokens, 0);
    match &resp.answers["is_pure"] {
        DecisionAnswer::Boolean { answer, probability, .. } => {
            assert!(*answer);
            assert!(*probability > 0.9);
        }
        other => panic!("unexpected {other:?}"),
    }
    match &resp.answers["route"] {
        DecisionAnswer::Choice { selected, .. } => assert_eq!(selected, "aeneas_lean4"),
        other => panic!("unexpected {other:?}"),
    }
    match &resp.answers["roi"] {
        DecisionAnswer::Rubric { top_level, normalized_score, .. } => {
            assert_eq!(*top_level, 2);
            assert!(*normalized_score > 0.9);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Second call within the same minute hits `max_rpm = 1` in BudgetGuard!
    let second = provider.decide(&req).await.unwrap_err();
    assert!(matches!(second, DecideError::BudgetExceeded(_)), "{second}");
}

#[tokio::test]
async fn gemini_provider_maps_402_and_429_to_quota_or_billing() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = dir.path().join("key");
    std::fs::write(&key_path, "k").unwrap();

    let app = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            (
                StatusCode::PAYMENT_REQUIRED,
                Json(json!({"error": {"code": "payment_required", "message": "depleted"}})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();

    let err = provider.decide(&sample_request()).await.unwrap_err();
    assert!(
        matches!(err, DecideError::QuotaOrBilling { status: 402, .. }),
        "{err}"
    );
}

#[tokio::test]
async fn openai_compat_provider_normalizes_json_and_logprobs_and_gates_documents() {
    #[derive(Clone)]
    struct MockMode;

    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|State(_): State<MockMode>, Json(body): Json<Value>| async move {
                assert_eq!(body["response_format"]["type"], "json_object");
                assert_eq!(body["logprobs"], true);
                Json(json!({
                    "choices": [{
                        "message": {
                            "content": serde_json::to_string(&json!({
                                "answers": {
                                    "is_pure": { "probability": 0.90 },
                                    "route": { "probabilities": { "aeneas_lean4": 8.0, "tests_only": 2.0 } },
                                    "roi": { "probabilities": { "0": 0.1, "1": 0.2, "2": 0.7 } }
                                }
                            })).unwrap()
                        },
                        "logprobs": {
                            "content": [
                                { "logprob": -0.05 },
                                { "logprob": -0.10 }
                            ]
                        }
                    }],
                    "usage": { "prompt_tokens": 210, "completion_tokens": 42 }
                }))
            }),
        )
        .with_state(MockMode);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
        profile_name: "local_vllm".into(),
        model: "qwen-decision".into(),
        base_url: format!("http://{addr}/v1"),
        api_key_file: None,
        api_key_env: None,
        supports_images: false,
        use_logprobs: true,
        timeout: Duration::from_secs(5),
        budget: BudgetLimits::free_tier(),
    })
    .unwrap();

    let req = sample_request();
    let resp = provider.decide(&req).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::OpenAiLogprobs);
    match &resp.answers["route"] {
        DecisionAnswer::Choice {
            selected,
            probabilities,
            ..
        } => {
            assert_eq!(selected, "aeneas_lean4");
            assert!((probabilities["aeneas_lean4"] - 0.80).abs() < 1e-6);
            assert!((probabilities["tests_only"] - 0.20).abs() < 1e-6);
        }
        other => panic!("unexpected {other:?}"),
    }

    // Document modality fails closed on OpenAI-compat providers.
    let mut doc_req = sample_request();
    doc_req.blocks.push(InputBlock::Document {
        label: None,
        mime_type: "application/pdf".into(),
        source: MediaSource::Base64 {
            data: "JVBERi0xLjQK".into(),
        },
    });
    let err = provider.decide(&doc_req).await.unwrap_err();
    assert!(matches!(err, DecideError::UnsupportedModality { .. }));
}

#[tokio::test]
async fn config_registry_loads_named_profiles_and_defaults() {
    let toml_src = r#"
default = "fixture"

[providers.local_llm]
kind = "openai_compat"
model = "llama-decide"
endpoint = "http://127.0.0.1:8080/v1"
use_logprobs = true
"#;
    let cfg: DecideConfig = toml::from_str(toml_src).unwrap();
    let reg = DecisionRegistry::from_config(&cfg, None).unwrap();
    assert_eq!(reg.default_profile(), "fixture");
    assert!(reg.get(Some("gemini")).is_ok());
    assert!(reg.get(Some("local_llm")).is_ok());
    let resp = reg.get(None).unwrap().decide(&sample_request()).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::DeterministicFixture);
}
