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
    //    AND usage is reconciled even when JSON fails validation!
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
                        "usage": { "prompt_tokens": 500, "completion_tokens": 50 }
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
        assert!(p.budget_guard().snapshot().total_tokens_used >= 550);
    }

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
async fn fixture_provider_keys_by_request_digest_and_rejects_mismatched_batch() {
    let fp = FixtureProvider::new("fixture");
    let r1 = sample_request();
    let mut r2 = sample_request();
    r2.questions.remove("roi");
    assert_eq!(r1.input_digest(), r2.input_digest());
    assert_ne!(r1.request_digest(), r2.request_digest());

    let recorded = fp.decide(&r1).await.unwrap();
    fp.record_for_request(&r1, recorded.answers.clone()).unwrap();
    // Reusing the same evidence with a different question batch MUST NOT hit r1's fixture!
    let r2_ans = fp.decide(&r2).await.unwrap();
    assert!(!r2_ans.answers.contains_key("roi"));
}

#[tokio::test]
async fn config_registry_loads_named_profiles_and_does_not_leak_default_creds() {
    let toml_src = r#"
default = "fixture"

[providers.local_llm]
kind = "openai_compat"
model = "llama-decide"
endpoint = "http://127.0.0.1:8080/v1"
use_logprobs = true

[providers.gemini_alt]
kind = "gemini_decisions"
model = "gemini-decision-2"
api_key_env = "CUSTOM_ONLY_ENV"
"#;
    let cfg: DecideConfig = toml::from_str(toml_src).unwrap();
    let reg = DecisionRegistry::from_config(&cfg, None).unwrap();
    assert_eq!(reg.default_profile(), "fixture");
    assert!(reg.get(Some("gemini")).is_ok());
    assert!(reg.get(Some("local_llm")).is_ok());
    assert!(reg.get(Some("gemini_alt")).is_ok());
    let resp = reg.get(None).unwrap().decide(&sample_request()).await.unwrap();
    assert_eq!(resp.calibration, CalibrationKind::DeterministicFixture);
}
