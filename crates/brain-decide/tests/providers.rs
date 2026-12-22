use std::collections::BTreeMap;
use std::time::Duration;

use axum::{http::StatusCode, routing::post, Json, Router};
use brain_decide::{
    render::{render_blocks, RenderedPart},
    BudgetLimits, CalibrationKind, DecideConfig, DecideError, DecisionAnswer, DecisionProvider,
    DecisionQuestion, DecisionRegistry, DecisionRequest, FixtureProvider, GeminiDecisionsConfig,
    GeminiDecisionsProvider, InputBlock, MediaSource, OpenAiCompatConfig, OpenAiCompatProvider,
    ProseRole, RenderFormat,
};
use serde_json::{json, Value};

const TEST_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const TEST_PDF_B64: &str = "JVBERi0xLjQK";

fn write_secret_file(dir: &tempfile::TempDir, name: &str, contents: &str, mode: u32) -> std::path::PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    path
}

fn sample_request() -> DecisionRequest {
    let mut options = BTreeMap::new();
    options.insert(
        "aeneas_lean4".into(),
        "Extract pure Rust via Charon/Aeneas".into(),
    );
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

async fn spawn_router(app: Router) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

#[tokio::test]
async fn gemini_provider_round_trips_multimodal_parts_criteria_and_budget() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = write_secret_file(&dir, "gemini_api_key", "test-secret-key\n", 0o600);

    let app = Router::new().route(
        "/v1beta/decisions",
        post(
            |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(
                    headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                    Some("test-secret-key")
                );
                assert_eq!(body["model"], "gemini-decision-2");
                assert_eq!(body["questions"]["is_pure"]["type"], "noul");
                assert_eq!(
                    body["questions"]["is_pure"]["criteria"]["true_description"],
                    "Deterministic, no I/O"
                );
                assert_eq!(body["questions"]["route"]["type"], "choice");
                assert!(body["questions"]["route"]["criteria"].is_object());
                assert_eq!(body["questions"]["roi"]["type"], "score");
                assert!(body["questions"]["roi"]["criteria"].is_array());
                // Assert transmitted multimodal input parts (image & document).
                let parts = body["input"].as_array().unwrap();
                assert!(
                    parts.iter().any(|p| p["type"] == "image"
                        && p["mime_type"] == "image/png"
                        && p["data"] == TEST_PNG_B64),
                    "missing image part: {parts:?}"
                );
                assert!(
                    parts.iter().any(|p| p["type"] == "document"
                        && p["mime_type"] == "application/pdf"
                        && p["data"] == TEST_PDF_B64),
                    "missing document part: {parts:?}"
                );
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
            },
        ),
    );
    let addr = spawn_router(app).await;

    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        profile_name: "gemini".into(),
        model: "gemini-decision-2".into(),
        endpoint: format!("http://{addr}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        timeout: Duration::from_secs(5),
        budget: BudgetLimits {
            max_rpm: 1,
            max_tpm: 20_000,
            max_rpd: 10,
            max_total_tokens: 20_000,
        },
    })
    .unwrap();

    let mut req = sample_request();
    req.blocks.push(InputBlock::Image {
        label: Some("diagram".into()),
        mime_type: "image/png".into(),
        source: MediaSource::Base64 {
            data: TEST_PNG_B64.into(),
        },
    });
    req.blocks.push(InputBlock::Document {
        label: Some("spec.pdf".into()),
        mime_type: "application/pdf".into(),
        source: MediaSource::Base64 {
            data: TEST_PDF_B64.into(),
        },
    });

    let resp = provider.decide(&req).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::NativeDecisionApi);
    assert_eq!(resp.usage.input_tokens, 180);
    assert_eq!(resp.usage.output_tokens, 0);
    assert!(matches!(
        &resp.answers["is_pure"],
        DecisionAnswer::Boolean { answer: true, probability, .. } if *probability > 0.9
    ));
    assert!(matches!(
        &resp.answers["route"],
        DecisionAnswer::Choice { selected, .. } if selected == "aeneas_lean4"
    ));
    assert!(matches!(
        &resp.answers["roi"],
        DecisionAnswer::Rubric { top_level: 2, normalized_score, .. } if *normalized_score > 0.9
    ));

    let second = provider.decide(&req).await.unwrap_err();
    assert!(matches!(second, DecideError::BudgetExceeded(_)), "{second}");
}

#[tokio::test]
async fn gemini_rejects_out_of_set_answers_bad_mass_and_reconciles_blocked_usage() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = write_secret_file(&dir, "k", "SENTINEL_SECRET_XYZ", 0o600);

    let bad_cases = vec![
        // Unknown choice option
        json!({
            "answers": {
                "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                "route": { "type": "choice", "choice": "invented", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                "roi": { "type": "score", "score": 1.0, "probabilities": { "0": 0.0, "1": 1.0, "2": 0.0 }, "legend": {}, "confidence": 1.0 }
            }
        }),
        // Missing probability key / zero mass
        json!({
            "answers": {
                "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": {}, "confidence": 0.9 },
                "roi": { "type": "score", "score": 1.0, "probabilities": { "0": 0.0, "1": 1.0, "2": 0.0 }, "legend": {}, "confidence": 1.0 }
            }
        }),
        // Out-of-range rubric score
        json!({
            "answers": {
                "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                "roi": { "type": "score", "score": 9.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
            }
        }),
        // Inconsistent rubric score vs probabilities
        json!({
            "answers": {
                "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                "roi": { "type": "score", "score": 0.1, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
            }
        }),
    ];

    for (i, payload) in bad_cases.into_iter().enumerate() {
        let app = Router::new().route(
            "/v1beta/decisions",
            post(move || {
                let p = payload.clone();
                async move { Json(p) }
            }),
        );
        let addr = spawn_router(app).await;
        let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            endpoint: format!("http://{addr}/v1beta/decisions"),
            api_key_file: Some(key_path.clone()),
            api_key_env: None,
            ..GeminiDecisionsConfig::default()
        })
        .unwrap();
        let err = provider.decide(&sample_request()).await.unwrap_err();
        assert!(
            matches!(err, DecideError::ProviderWire { .. }),
            "case {i}: expected ProviderWire, got {err}"
        );
    }

    // Blocked response MUST still reconcile usage tokens!
    let app = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "prompt_feedback": { "block_reason": "safety", "block_reason_message": "blocked SENTINEL_SECRET_XYZ" },
                "usage": { "total_input_tokens": 9999, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr = spawn_router(app).await;
    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err = provider.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err, DecideError::Blocked { .. }), "{err}");
    assert!(!err.to_string().contains("SENTINEL_SECRET_XYZ"));
    assert!(!format!("{err:?}").contains("SENTINEL_SECRET_XYZ"));
    assert_eq!(provider.budget_guard().snapshot().total_tokens_used, 9999);
}

#[tokio::test]
async fn gemini_maps_402_and_429_redacts_secrets_and_disables_redirects() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = write_secret_file(&dir, "k", "MY_SUPER_SECRET_KEY", 0o600);

    for code in [StatusCode::PAYMENT_REQUIRED, StatusCode::TOO_MANY_REQUESTS] {
        let app = Router::new().route(
            "/v1beta/decisions",
            post(move || async move {
                (
                    code,
                    Json(json!({"error": {"message": "echo MY_SUPER_SECRET_KEY failed"}})),
                )
            }),
        );
        let addr = spawn_router(app).await;
        let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
            endpoint: format!("http://{addr}/v1beta/decisions"),
            api_key_file: Some(key_path.clone()),
            api_key_env: None,
            ..GeminiDecisionsConfig::default()
        })
        .unwrap();
        let err = provider.decide(&sample_request()).await.unwrap_err();
        assert!(
            matches!(err, DecideError::QuotaOrBilling { status, .. } if status == code.as_u16()),
            "{err}"
        );
        assert!(!err.to_string().contains("MY_SUPER_SECRET_KEY"));
        assert!(!format!("{err:?}").contains("MY_SUPER_SECRET_KEY"));
    }

    // Redirect must NOT be followed.
    let app = Router::new().route(
        "/v1beta/decisions",
        post(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "http://127.0.0.1:1/steal")]) }),
    );
    let addr = spawn_router(app).await;
    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err = provider.decide(&sample_request()).await.unwrap_err();
    assert!(
        matches!(err, DecideError::ProviderWire { ref detail, .. } if detail.contains("307")),
        "{err}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn credential_file_rejects_insecure_permissions_and_empty_file() {
    let dir = tempfile::tempdir().unwrap();
    let world_readable = write_secret_file(&dir, "bad", "k", 0o644);
    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        api_key_file: Some(world_readable),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err = provider.decide(&sample_request()).await.unwrap_err();
    assert!(
        matches!(err, DecideError::MissingCredentials { ref detail, .. } if detail.contains("chmod 600")),
        "{err}"
    );

    let empty = write_secret_file(&dir, "empty", "  \n", 0o600);
    let provider2 = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        api_key_file: Some(empty),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err2 = provider2.decide(&sample_request()).await.unwrap_err();
    assert!(
        matches!(err2, DecideError::MissingCredentials { ref detail, .. } if detail.contains("empty")),
        "{err2}"
    );
}

#[tokio::test]
async fn openai_compat_handles_logprobs_numeric_rubric_11_levels_overflow_and_malformed_json() {
    // 1. Valid call with logprobs + 11-level rubric point mass at level 10!
    let mut req_11 = sample_request();
    req_11.questions.insert(
        "rubric11".into(),
        DecisionQuestion::Rubric {
            instructions: "11-level rubric".into(),
            levels: (0..11).map(|i| format!("L{i}")).collect(),
        },
    );
    let mut probs_11 = serde_json::Map::new();
    for i in 0..11 {
        probs_11.insert(i.to_string(), json!(if i == 10 { 1.0 } else { 0.0 }));
    }
    let probs_11_val = Value::Object(probs_11);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let p11 = probs_11_val.clone();
            async move {
                assert_eq!(body["response_format"]["type"], "json_object");
                assert_eq!(body["logprobs"], true);
                assert_eq!(body["max_tokens"], 1024);
                Json(json!({
                    "choices": [{
                        "message": {
                            "content": serde_json::to_string(&json!({
                                "answers": {
                                    "is_pure": { "probability": 0.90 },
                                    "route": { "probabilities": { "aeneas_lean4": 1e308, "tests_only": 1e308 } },
                                    "roi": { "probabilities": { "0": 0.1, "1": 0.2, "2": 0.7 } },
                                    "rubric11": { "probabilities": p11 }
                                }
                            })).unwrap()
                        },
                        "logprobs": { "content": [{ "logprob": -0.05 }, { "logprob": -0.10 }] }
                    }],
                    "usage": { "prompt_tokens": 210, "completion_tokens": 42 }
                }))
            }
        }),
    );
    let addr = spawn_router(app).await;
    let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
        profile_name: "local_vllm".into(),
        model: "qwen-decision".into(),
        base_url: format!("http://{addr}/v1"),
        api_key_file: None,
        api_key_env: None,
        supports_images: false,
        use_logprobs: true,
        max_output_tokens: 1024,
        timeout: Duration::from_secs(5),
        budget: BudgetLimits::free_tier(),
    })
    .unwrap();
    let resp = provider.decide(&req_11).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::OpenAiLogprobs);
    // Overflow-safe normalization: [1e308, 1e308] -> [0.5, 0.5]
    let expected_lp = (-0.075f64).exp();
    match &resp.answers["route"] {
        DecisionAnswer::Choice {
            probabilities,
            confidence,
            ..
        } => {
            assert!((probabilities["aeneas_lean4"] - 0.5).abs() < 1e-6);
            assert!((probabilities["tests_only"] - 0.5).abs() < 1e-6);
            let want_conf = 0.7 * 0.5 + 0.3 * expected_lp;
            assert!((*confidence - want_conf).abs() < 1e-6);
        }
        other => panic!("unexpected {other:?}"),
    }
    // 11-level numeric order check: level 10 must NOT be scored as index 2!
    match &resp.answers["rubric11"] {
        DecisionAnswer::Rubric {
            expected_score,
            normalized_score,
            top_level,
            ..
        } => {
            assert_eq!(*top_level, 10);
            assert!((*expected_score - 10.0).abs() < 1e-6);
            assert!((*normalized_score - 1.0).abs() < 1e-6);
        }
        other => panic!("unexpected {other:?}"),
    }

    // 2. Non-object JSON & empty weights & bad answers envelope return ProviderWire (no panic!),
    //    AND usage > full reservation is reconciled EXACTLY even on malformed JSON/choices!
    for bad_content in [
        "[]",
        "null",
        "\"str\"",
        "42",
        "```json\n[]\n```",
        r#"{"answers": []}"#,
        r#"{"answers": {"is_pure": {"probability": 1.5}, "route": {"probabilities": {"aeneas_lean4": 0, "tests_only": 0}}, "roi": {"probabilities": {"0": 1, "1": 0, "2": 0}}}}"#,
        r#"{"answers": {"is_pure": {"probability": 0.5}, "route": {"probabilities": {"aeneas_lean4": 0, "tests_only": 0}}, "roi": {"probabilities": {"0": 1, "1": 0, "2": 0}}}}"#,
    ] {
        let content_owned = bad_content.to_string();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let c = content_owned.clone();
                async move {
                    Json(json!({
                        "choices": [{ "message": { "content": c } }],
                        "usage": { "prompt_tokens": 9000, "completion_tokens": 500 }
                    }))
                }
            }),
        );
        let addr = spawn_router(app).await;
        let p = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: format!("http://{addr}/v1"),
            ..OpenAiCompatConfig::default()
        })
        .unwrap();
        let err = p.decide(&sample_request()).await.unwrap_err();
        assert!(matches!(err, DecideError::ProviderWire { .. }), "{bad_content}: {err}");
        assert_eq!(p.budget_guard().snapshot().total_tokens_used, 9500);
    }

    // 2b. Missing `message` inside `choices[0]` MUST still reconcile reported usage > reservation!
    let app_bad_choice = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{ "finish_reason": "stop" }],
                "usage": { "prompt_tokens": 8800, "completion_tokens": 700 }
            }))
        }),
    );
    let addr_bc = spawn_router(app_bad_choice).await;
    let p_bc = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: format!("http://{addr_bc}/v1"),
        ..OpenAiCompatConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p_bc.decide(&sample_request()).await.unwrap_err(),
        DecideError::ProviderWire { .. }
    ));
    assert_eq!(p_bc.budget_guard().snapshot().total_tokens_used, 9500);

    // 3. Document modality fails closed.
    let mut doc_req = sample_request();
    doc_req.blocks.push(InputBlock::Document {
        label: None,
        mime_type: "application/pdf".into(),
        source: MediaSource::Base64 {
            data: TEST_PDF_B64.into(),
        },
    });
    assert!(matches!(
        provider.decide(&doc_req).await.unwrap_err(),
        DecideError::UnsupportedModality { .. }
    ));
}

#[test]
fn render_escapes_xml_tags_and_matches_json_format_for_captions() {
    let blocks = vec![
        InputBlock::Prose {
            role: None,
            title: Some("t\"<x>".into()),
            text: "a </evidence_block> b & c".into(),
        },
        InputBlock::Code {
            path: "a.rs".into(),
            sha256: None,
            language: "rust\n```inject".into(),
            symbol: None,
            source: "let s = \"```\";".into(),
            traits: None,
        },
        InputBlock::Image {
            label: Some("cap </media_caption>".into()),
            mime_type: "image/png".into(),
            source: MediaSource::Base64 {
                data: TEST_PNG_B64.into(),
            },
        },
    ];
    let xml = render_blocks(&blocks, RenderFormat::StructuredXml);
    let RenderedPart::Text(xml_text) = &xml[0] else {
        panic!("expected text part")
    };
    assert!(xml_text.contains("&lt;/evidence_block&gt;"));
    assert!(xml_text.contains("````rustinject"));
    assert!(xml_text.contains("&lt;/media_caption&gt;"));

    let js = render_blocks(&blocks, RenderFormat::CanonicalJson);
    let RenderedPart::Text(js_text) = &js[0] else {
        panic!("expected text part")
    };
    assert!(!js_text.contains("<media_caption"));
    assert!(js_text.contains("\"media_caption\""));
}

#[tokio::test]
async fn fixture_provider_replays_exact_recording_and_rejects_contradictions() {
    let fp = FixtureProvider::new("fixture");
    let r1 = sample_request();
    let mut r2 = sample_request();
    r2.questions.remove("roi");
    assert_eq!(r1.input_digest(), r2.input_digest());
    assert_ne!(r1.request_digest(), r2.request_digest());

    // Record a distinguishable valid answer (different from heuristic!).
    let mut recorded = BTreeMap::new();
    recorded.insert(
        "is_pure".into(),
        DecisionAnswer::Boolean {
            probability: 0.13,
            answer: false,
            confidence: 0.87,
        },
    );
    let mut probs = BTreeMap::new();
    probs.insert("aeneas_lean4".into(), 0.25);
    probs.insert("tests_only".into(), 0.75);
    recorded.insert(
        "route".into(),
        DecisionAnswer::Choice {
            selected: "tests_only".into(),
            probabilities: probs,
            confidence: 0.75,
        },
    );
    let mut rprobs = BTreeMap::new();
    rprobs.insert("0".into(), 0.8);
    rprobs.insert("1".into(), 0.2);
    rprobs.insert("2".into(), 0.0);
    let mut legend = BTreeMap::new();
    legend.insert("0".into(), "Low ROI".into());
    legend.insert("1".into(), "Moderate ROI".into());
    legend.insert("2".into(), "High ROI".into());
    recorded.insert(
        "roi".into(),
        DecisionAnswer::Rubric {
            expected_score: 0.2,
            normalized_score: 0.1,
            top_level: 0,
            probabilities: rprobs,
            legend,
            confidence: 0.8,
        },
    );
    fp.record_for_request(&r1, recorded.clone()).unwrap();
    let replayed = fp.decide(&r1).await.unwrap();
    assert_eq!(replayed.answers, recorded);

    // Reusing identical evidence with a different question batch MUST NOT hit r1's fixture.
    let r2_ans = fp.decide(&r2).await.unwrap();
    assert!(!r2_ans.answers.contains_key("roi"));

    // Contradictory boolean answer MUST be rejected.
    let mut bad_bool = recorded.clone();
    bad_bool.insert(
        "is_pure".into(),
        DecisionAnswer::Boolean {
            probability: 0.1,
            answer: true,
            confidence: 0.9,
        },
    );
    assert!(fp.record_for_request(&r1, bad_bool).is_err());

    // Extra question ID MUST be rejected.
    let mut extra_q = recorded.clone();
    extra_q.insert(
        "extra".into(),
        DecisionAnswer::Boolean {
            probability: 0.9,
            answer: true,
            confidence: 0.9,
        },
    );
    assert!(fp.record_for_request(&r1, extra_q).is_err());

    // Bad choice mass MUST be rejected.
    let mut bad_choice = recorded.clone();
    let mut bad_p = BTreeMap::new();
    bad_p.insert("aeneas_lean4".into(), 0.1);
    bad_p.insert("tests_only".into(), 0.1);
    bad_choice.insert(
        "route".into(),
        DecisionAnswer::Choice {
            selected: "tests_only".into(),
            probabilities: bad_p,
            confidence: 0.1,
        },
    );
    assert!(fp.record_for_request(&r1, bad_choice).is_err());

    // Negative expected_score/normalized_score MUST be rejected even within 0.02 of 0.0!
    let mut neg_score = recorded.clone();
    let mut np = BTreeMap::new();
    np.insert("0".into(), 1.0);
    np.insert("1".into(), 0.0);
    np.insert("2".into(), 0.0);
    let mut leg = BTreeMap::new();
    leg.insert("0".into(), "Low ROI".into());
    leg.insert("1".into(), "Moderate ROI".into());
    leg.insert("2".into(), "High ROI".into());
    neg_score.insert(
        "roi".into(),
        DecisionAnswer::Rubric {
            expected_score: -0.01,
            normalized_score: -0.01,
            top_level: 0,
            probabilities: np.clone(),
            legend: leg.clone(),
            confidence: 1.0,
        },
    );
    assert!(fp.record_for_request(&r1, neg_score).is_err());

    // Contradictory legend MUST be rejected!
    let mut bad_leg = recorded;
    leg.insert("0".into(), "Wrong label".into());
    bad_leg.insert(
        "roi".into(),
        DecisionAnswer::Rubric {
            expected_score: 0.0,
            normalized_score: 0.0,
            top_level: 0,
            probabilities: np,
            legend: leg,
            confidence: 1.0,
        },
    );
    assert!(fp.record_for_request(&r1, bad_leg).is_err());
}

#[tokio::test]
async fn config_registry_allows_single_explicit_restrictive_gemini_profile() {
    let toml_src = r#"
default = "careful"
[providers.careful]
kind = "gemini_decisions"
budget = { max_rpm = 1, max_tpm = 40000, max_rpd = 5000, max_total_tokens = 250000 }
"#;
    let cfg: DecideConfig = toml::from_str(toml_src).unwrap();
    let reg = DecisionRegistry::from_config(&cfg, None).unwrap();
    assert_eq!(reg.default_profile(), "careful");
    assert!(reg.get(Some("careful")).is_ok());
    assert!(reg.get(Some("gemini")).is_ok());
}

#[tokio::test]
async fn config_registry_rejects_conflicting_shared_budgets_and_enforces_credential_isolation() {
    // 1. Conflicting limits in the same quota scope MUST fail in BOTH profile orders!
    for toml_src in [
        r#"
default = "a"
[providers.a]
kind = "gemini_decisions"
budget = { max_rpm = 150, max_tpm = 40000, max_rpd = 5000, max_total_tokens = 250000 }
[providers.b]
kind = "gemini_decisions"
budget = { max_rpm = 1, max_tpm = 40000, max_rpd = 5000, max_total_tokens = 250000 }
"#,
        r#"
default = "a"
[providers.a]
kind = "gemini_decisions"
budget = { max_rpm = 1, max_tpm = 40000, max_rpd = 5000, max_total_tokens = 250000 }
[providers.b]
kind = "gemini_decisions"
budget = { max_rpm = 150, max_tpm = 40000, max_rpd = 5000, max_total_tokens = 250000 }
"#,
    ] {
        let cfg: DecideConfig = toml::from_str(toml_src).unwrap();
        assert!(
            matches!(DecisionRegistry::from_config(&cfg, None), Err(DecideError::Config(_))),
            "conflicting shared budget must be refused"
        );
    }

    // 2. Direct GeminiDecisionsConfig with custom endpoint does NOT inherit implicit credentials.
    let custom_app = Router::new().route(
        "/v1beta/decisions",
        post(|| async { Json(json!({})) }),
    );
    let custom_addr = spawn_router(custom_app).await;
    let standalone = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{custom_addr}/v1beta/decisions"),
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let missing_err = standalone.decide(&sample_request()).await.unwrap_err();
    match missing_err {
        DecideError::MissingCredentials { detail, .. } => {
            assert!(detail.contains("gemini_api_key") && detail.contains("GEMINI_API_KEY"), "{detail}");
            assert!(detail.contains("openai_compat"), "{detail}");
            assert!(detail.contains("fixture") && detail.contains("not real inference"), "{detail}");
        }
        other => panic!("expected MissingCredentials, got {other:?}"),
    }

    // 3. Matching shared budgets share ONE guard across profiles; local OpenAI sends no Authorization header.
    let auth_app = Router::new().route(
        "/v1/chat/completions",
        post(|headers: axum::http::HeaderMap| async move {
            assert!(
                headers.get("authorization").is_none(),
                "local endpoint must not receive implicit auth header"
            );
            Json(json!({
                "choices": [{
                    "message": {
                        "content": serde_json::to_string(&json!({
                            "answers": {
                                "is_pure": { "probability": 0.9 },
                                "route": { "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 } },
                                "roi": { "probabilities": { "0": 0.0, "1": 0.2, "2": 0.8 } }
                            }
                        })).unwrap()
                    }
                }],
                "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
            }))
        }),
    );
    let local_addr = spawn_router(auth_app).await;
    let toml_shared = format!(
        r#"
default = "p1"
[providers.p1]
kind = "openai_compat"
model = "m1"
endpoint = "http://{local_addr}/v1"
budget = {{ max_rpm = 1, max_tpm = 40000, max_rpd = 10, max_total_tokens = 40000 }}
[providers.p2]
kind = "openai_compat"
model = "m2"
endpoint = "http://{local_addr}/v1"
budget = {{ max_rpm = 1, max_tpm = 40000, max_rpd = 10, max_total_tokens = 40000 }}
"#
    );
    let cfg: DecideConfig = toml::from_str(&toml_shared).unwrap();
    let reg = DecisionRegistry::from_config(&cfg, None).unwrap();
    reg.get(Some("p1")).unwrap().decide(&sample_request()).await.unwrap();
    assert!(matches!(
        reg.get(Some("p2")).unwrap().decide(&sample_request()).await.unwrap_err(),
        DecideError::BudgetExceeded(_)
    ));
}

#[tokio::test]
async fn gemini_normalizes_rounded_probs_reconciles_malformed_answer_and_redacts_block_reason() {
    let dir = tempfile::tempdir().unwrap();
    let key_path = write_secret_file(&dir, "k", "SUPER_SECRET_BLOCK", 0o600);

    // 1. Rounded distribution summing to 0.99 is normalized to sum 1.0 in output!
    let app_round = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.60, "tests_only": 0.39 }, "confidence": 0.60 },
                    "roi": { "type": "score", "score": 1.98, "probabilities": { "0": 0.0, "1": 0.0, "2": 0.99 }, "legend": {}, "confidence": 0.99 }
                },
                "usage": { "total_input_tokens": 120, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr_r = spawn_router(app_round).await;
    let p_r = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_r}/v1beta/decisions"),
        api_key_file: Some(key_path.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let resp = p_r.decide(&sample_request()).await.unwrap();
    match &resp.answers["route"] {
        DecisionAnswer::Choice { probabilities, .. } => {
            let sum: f64 = probabilities.values().sum();
            assert!((sum - 1.0).abs() < 1e-9, "sum={sum}");
        }
        other => panic!("unexpected {other:?}"),
    }

    // 2. Malformed typed answer missing `probabilities` MUST still reconcile usage=9999!
    let app_mal = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "SUPER_SECRET_BLOCK" }
                },
                "usage": { "total_input_tokens": 9999, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr_m = spawn_router(app_mal).await;
    let p_m = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_m}/v1beta/decisions"),
        api_key_file: Some(key_path.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err_m = p_m.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err_m, DecideError::ProviderWire { .. }), "{err_m}");
    assert!(!err_m.to_string().contains("SUPER_SECRET_BLOCK"));
    assert_eq!(p_m.budget_guard().snapshot().total_tokens_used, 9999);

    // 3. block_reason and unknown choice value MUST be redacted!
    let app_br = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "prompt_feedback": { "block_reason": "safety_SUPER_SECRET_BLOCK", "block_reason_message": "bad" }
            }))
        }),
    );
    let addr_b = spawn_router(app_br).await;
    let p_b = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_b}/v1beta/decisions"),
        api_key_file: Some(key_path.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err_b = p_b.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err_b, DecideError::Blocked { .. }), "{err_b}");
    assert!(!err_b.to_string().contains("SUPER_SECRET_BLOCK"));
    assert!(!format!("{err_b:?}").contains("SUPER_SECRET_BLOCK"));

    // 4. Complete valid distribution with sentinel unknown choice reaches membership check & redacts.
    let app_unk = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": {
                        "type": "choice",
                        "choice": "unknown_SUPER_SECRET_BLOCK",
                        "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 },
                        "confidence": 0.9
                    },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                }
            }))
        }),
    );
    let addr_u = spawn_router(app_unk).await;
    let p_u = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_u}/v1beta/decisions"),
        api_key_file: Some(key_path.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err_u = p_u.decide(&sample_request()).await.unwrap_err();
    assert!(
        matches!(err_u, DecideError::ProviderWire { ref detail, .. } if detail.contains("not in requested options")),
        "{err_u}"
    );
    assert!(!err_u.to_string().contains("SUPER_SECRET_BLOCK"));
    assert!(!format!("{err_u:?}").contains("SUPER_SECRET_BLOCK"));

    // 5. Malformed sibling usage field & malformed prompt_feedback MUST reconcile valid usage counts and error.
    let app_mu = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                },
                "usage": { "total_input_tokens": 9999, "total_output_tokens": "bad" }
            }))
        }),
    );
    let addr_mu = spawn_router(app_mu).await;
    let p_mu = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_mu}/v1beta/decisions"),
        api_key_file: Some(key_path.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err_mu = p_mu.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err_mu, DecideError::ProviderWire { .. }), "{err_mu}");
    assert_eq!(p_mu.budget_guard().snapshot().total_tokens_used, 9999);

    let app_mf = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "prompt_feedback": { "block_reason": 12345 },
                "usage": { "total_input_tokens": 9999, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr_mf = spawn_router(app_mf).await;
    let p_mf = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_mf}/v1beta/decisions"),
        api_key_file: Some(key_path),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let err_mf = p_mf.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err_mf, DecideError::ProviderWire { .. }), "{err_mf}");
    assert_eq!(p_mf.budget_guard().snapshot().total_tokens_used, 9999);

    // 6. OpenAI malformed sibling usage field charges valid prompt_tokens and errors.
    let app_omu = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": { "content": "{}" }
                }],
                "usage": { "prompt_tokens": 9500, "completion_tokens": "bad" }
            }))
        }),
    );
    let addr_omu = spawn_router(app_omu).await;
    let p_omu = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: format!("http://{addr_omu}/v1"),
        ..OpenAiCompatConfig::default()
    })
    .unwrap();
    let err_omu = p_omu.decide(&sample_request()).await.unwrap_err();
    assert!(matches!(err_omu, DecideError::ProviderWire { .. }), "{err_omu}");
    assert_eq!(p_omu.budget_guard().snapshot().total_tokens_used, 9500);

    // 7. Invalid primary Gemini input count still falls back to aggregate total_tokens=9999;
    //    aggregate-only total_tokens=500 with output=100 reports input=400/output=100 (no double count).
    let app_gf = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                },
                "usage": { "total_input_tokens": "bad", "total_tokens": 9999, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr_gf = spawn_router(app_gf).await;
    let dir_u = tempfile::tempdir().unwrap();
    let kp_u = write_secret_file(&dir_u, "k", "SECRET_U", 0o600);
    let p_gf = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_gf}/v1beta/decisions"),
        api_key_file: Some(kp_u.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p_gf.decide(&sample_request()).await.unwrap_err(),
        DecideError::ProviderWire { .. }
    ));
    assert_eq!(p_gf.budget_guard().snapshot().total_tokens_used, 9999);

    let app_agg = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                },
                "usage": { "total_tokens": 1000, "total_output_tokens": 100 }
            }))
        }),
    );
    let addr_agg = spawn_router(app_agg).await;
    let p_agg = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_agg}/v1beta/decisions"),
        api_key_file: Some(kp_u.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let r_agg = p_agg.decide(&sample_request()).await.unwrap();
    assert_eq!(r_agg.usage.input_tokens, 900);
    assert_eq!(r_agg.usage.output_tokens, 100);
    assert_eq!(p_agg.budget_guard().snapshot().total_tokens_used, 1000);

    // Mixed fallback: when total_input_tokens is absent, prefer aggregate minus
    // output over initial_input_tokens so telemetry matches reconciled usage.
    let app_mix = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                },
                "usage": { "initial_input_tokens": 200, "total_tokens": 1000, "total_output_tokens": 0 }
            }))
        }),
    );
    let addr_mix = spawn_router(app_mix).await;
    let p_mix = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_mix}/v1beta/decisions"),
        api_key_file: Some(kp_u.clone()),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    let r_mix = p_mix.decide(&sample_request()).await.unwrap();
    assert_eq!(r_mix.usage.input_tokens, 1000);
    assert_eq!(r_mix.usage.output_tokens, 0);
    assert_eq!(p_mix.budget_guard().snapshot().total_tokens_used, 1000);

    // 8. Usage JSON arrays MUST be rejected on both Gemini and OpenAI.
    let app_garr = Router::new().route(
        "/v1beta/decisions",
        post(|| async {
            Json(json!({
                "answers": {
                    "is_pure": { "type": "noul", "noul": 0.9, "confidence": 0.9 },
                    "route": { "type": "choice", "choice": "aeneas_lean4", "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 }, "confidence": 0.9 },
                    "roi": { "type": "score", "score": 2.0, "probabilities": { "0": 0.0, "1": 0.0, "2": 1.0 }, "legend": {}, "confidence": 1.0 }
                },
                "usage": [9000, 500]
            }))
        }),
    );
    let addr_ga = spawn_router(app_garr).await;
    let p_ga = GeminiDecisionsProvider::new(GeminiDecisionsConfig {
        endpoint: format!("http://{addr_ga}/v1beta/decisions"),
        api_key_file: Some(kp_u),
        api_key_env: None,
        ..GeminiDecisionsConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p_ga.decide(&sample_request()).await.unwrap_err(),
        DecideError::ProviderWire { ref detail, .. } if detail.contains("JSON object")
    ));

    let app_oarr = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "choices": [{
                    "message": {
                        "content": serde_json::to_string(&json!({
                            "answers": {
                                "is_pure": { "probability": 0.9 },
                                "route": { "probabilities": { "aeneas_lean4": 0.9, "tests_only": 0.1 } },
                                "roi": { "probabilities": { "0": 0.0, "1": 0.2, "2": 0.8 } }
                            }
                        })).unwrap()
                    }
                }],
                "usage": [9000, 500]
            }))
        }),
    );
    let addr_oa = spawn_router(app_oarr).await;
    let p_oa = OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: format!("http://{addr_oa}/v1"),
        ..OpenAiCompatConfig::default()
    })
    .unwrap();
    assert!(matches!(
        p_oa.decide(&sample_request()).await.unwrap_err(),
        DecideError::ProviderWire { ref detail, .. } if detail.contains("JSON object")
    ));
}
