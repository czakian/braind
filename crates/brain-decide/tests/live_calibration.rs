//! Offline validation of M2 `eval_cases` plus `#[ignore]` live calibration
//! against `gemini-decision-2` (14 HTTP requests under a strict spend cap).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine as _;
use brain_decide::eval_cases::{
    build_probe_suite, check_expected, crc32_ieee, generate_solid_png, generate_verdict_pdf,
    CounterfactualAssertion, ExpectedAnswer,
};
use brain_decide::render::{estimate_request_tokens, render_blocks};
use brain_decide::{
    BudgetGuard, BudgetLimits, DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionRequest,
    GeminiDecisionsConfig, GeminiDecisionsProvider, InputBlock, MediaSource,
};
use serde_json::{json, Value};

const CALIBRATION_MAX_TOTAL_TOKENS: u64 = 17_999;

fn wire_question_bytes(req: &DecisionRequest) -> usize {
    let mut map = BTreeMap::new();
    for (qid, q) in &req.questions {
        let v = match q {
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
        };
        map.insert(qid.as_str(), v);
    }
    serde_json::to_vec(&map).unwrap_or_default().len()
}

fn validate_png(bytes: &[u8], expected_w: u32, expected_h: u32, expected_rgb: [u8; 3]) {
    assert!(bytes.len() > 8 + 12 + 13, "PNG too short");
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        "bad PNG signature"
    );
    let mut pos = 8usize;
    let mut saw_ihdr = false;
    let mut saw_idat = false;
    let mut saw_iend = false;
    let mut idat_bytes = Vec::new();
    while pos < bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let ctype: &[u8; 4] = bytes[pos + 4..pos + 8].try_into().unwrap();
        let data = &bytes[pos + 8..pos + 8 + len];
        let got_crc = u32::from_be_bytes(bytes[pos + 8 + len..pos + 12 + len].try_into().unwrap());
        let mut crc_buf = Vec::with_capacity(4 + len);
        crc_buf.extend_from_slice(ctype);
        crc_buf.extend_from_slice(data);
        assert_eq!(
            got_crc,
            crc32_ieee(&crc_buf),
            "CRC mismatch in chunk {:?}",
            std::str::from_utf8(ctype)
        );
        match ctype {
            b"IHDR" => {
                assert_eq!(len, 13);
                assert_eq!(u32::from_be_bytes(data[0..4].try_into().unwrap()), expected_w);
                assert_eq!(u32::from_be_bytes(data[4..8].try_into().unwrap()), expected_h);
                assert_eq!(&data[8..13], &[8, 2, 0, 0, 0]);
                saw_ihdr = true;
            }
            b"IDAT" => {
                idat_bytes.extend_from_slice(data);
                saw_idat = true;
            }
            b"IEND" => {
                assert_eq!(len, 0);
                saw_iend = true;
            }
            _ => {}
        }
        pos += 12 + len;
    }
    assert_eq!(pos, bytes.len(), "trailing bytes after IEND");
    assert!(saw_ihdr && saw_idat && saw_iend, "missing core PNG chunk");
    // Validate zlib header and stored DEFLATE payload matches expected RGB pixels.
    assert_eq!(&idat_bytes[0..2], &[0x78, 0x01]);
    assert_eq!((u16::from_be_bytes([idat_bytes[0], idat_bytes[1]])) % 31, 0);
    assert_eq!(idat_bytes[2], 0x01, "expected single final stored block");
    let block_len = u16::from_le_bytes([idat_bytes[3], idat_bytes[4]]) as usize;
    let block_nlen = u16::from_le_bytes([idat_bytes[5], idat_bytes[6]]);
    assert_eq!(block_len as u16, !block_nlen, "DEFLATE NLEN mismatch");
    let raw = &idat_bytes[7..7 + block_len];
    let row_len = 1 + (expected_w as usize) * 3;
    assert_eq!(raw.len(), row_len * (expected_h as usize));
    assert_eq!(raw[0], 0);
    assert_eq!(&raw[1..4], &expected_rgb);
}

fn validate_pdf(bytes: &[u8], expected_text: &str) {
    let s = std::str::from_utf8(bytes).expect("minimal PDF must be valid UTF-8/ASCII");
    assert!(s.starts_with("%PDF-1.4\n"), "bad PDF header");
    assert!(s.ends_with("%%EOF\n"), "bad PDF EOF marker");
    let text_cmd = format!("BT /F1 18 Tf 20 50 Td ({expected_text}) Tj ET");
    assert!(s.contains(&text_cmd), "missing expected PDF text command");

    let startxref_pos = s.rfind("startxref\n").expect("missing startxref");
    let rest = &s[startxref_pos + "startxref\n".len()..];
    let xref_off: usize = rest
        .lines()
        .next()
        .expect("missing startxref number")
        .trim()
        .parse()
        .expect("invalid startxref offset");
    assert!(s[xref_off..].starts_with("xref\n"), "startxref points outside xref table");

    let mut lines = s[xref_off..].lines();
    assert_eq!(lines.next(), Some("xref"));
    let range_line = lines.next().expect("missing xref range");
    let count: usize = range_line
        .split_whitespace()
        .nth(1)
        .expect("missing xref count")
        .parse()
        .expect("bad xref count");
    assert_eq!(count, 6, "expected 6 xref entries (0..=5)");
    assert_eq!(lines.next(), Some("0000000000 65535 f "));
    for obj_num in 1..count {
        let entry = lines.next().expect("truncated xref table");
        assert_eq!(entry.len(), 19, "xref line without LF must be 19 chars: {entry:?}");
        let off: usize = entry[..10].parse().expect("bad object offset");
        let expected_hdr = format!("{obj_num} 0 obj\n");
        assert!(
            s[off..].starts_with(&expected_hdr),
            "xref[{obj_num}] offset {off} does not point to {expected_hdr:?}"
        );
    }

    let len_marker = "<< /Length ";
    let len_start = s.find(len_marker).expect("missing /Length") + len_marker.len();
    let len_end = s[len_start..].find(" >>").expect("unterminated /Length");
    let declared_len: usize = s[len_start..len_start + len_end].parse().unwrap();
    let stream_start = s.find("stream\n").expect("missing stream") + "stream\n".len();
    let stream_end = s.find("\nendstream").expect("missing endstream");
    assert_eq!(declared_len, stream_end - stream_start, "PDF stream /Length mismatch");
}

#[test]
fn eval_cases_offline_validation_and_budget_fit() {
    let suite = build_probe_suite();
    let all = suite.all_requests();
    assert_eq!(all.len(), 14, "suite must contain exactly 14 requests (2 A/B + 6x2 CF)");

    let mut seen_kinds = BTreeSet::new();
    let mut seen_qtypes = BTreeSet::new();
    let mut digests = BTreeSet::new();
    let mut total_est_tokens = 0u64;

    let eng = base64::engine::general_purpose::STANDARD;
    for (label, req) in &all {
        req.validate()
            .unwrap_or_else(|e| panic!("{label} failed validation: {e}"));
        assert!(
            digests.insert(req.request_digest()),
            "duplicate request_digest for {label}"
        );
        for block in &req.blocks {
            match block {
                InputBlock::Prose { .. } => {
                    seen_kinds.insert("Prose");
                }
                InputBlock::Code { .. } => {
                    seen_kinds.insert("Code");
                }
                InputBlock::Diff { .. } => {
                    seen_kinds.insert("Diff");
                }
                InputBlock::Spec { .. } => {
                    seen_kinds.insert("Spec");
                }
                InputBlock::Record { .. } => {
                    seen_kinds.insert("Record");
                }
                InputBlock::CommandOutput { .. } => {
                    seen_kinds.insert("CommandOutput");
                }
                InputBlock::Table { .. } => {
                    seen_kinds.insert("Table");
                }
                InputBlock::Json { .. } => {
                    seen_kinds.insert("Json");
                }
                InputBlock::Image { source, .. } => {
                    seen_kinds.insert("Image");
                    if let MediaSource::Base64 { data } = source {
                        let raw = eng.decode(data).unwrap();
                        let rgb = if label.contains("green") {
                            [0, 255, 0]
                        } else {
                            [255, 0, 0]
                        };
                        validate_png(&raw, 16, 16, rgb);
                    }
                }
                InputBlock::Document { source, .. } => {
                    seen_kinds.insert("Document");
                    if let MediaSource::Base64 { data } = source {
                        let raw = eng.decode(data).unwrap();
                        let txt = if label.contains("approved") {
                            "VERDICT: APPROVED"
                        } else {
                            "VERDICT: REJECTED"
                        };
                        validate_pdf(&raw, txt);
                    }
                }
            }
        }
        for q in req.questions.values() {
            match q {
                DecisionQuestion::Boolean { .. } => {
                    seen_qtypes.insert("Boolean");
                }
                DecisionQuestion::Choice { .. } => {
                    seen_qtypes.insert("Choice");
                }
                DecisionQuestion::Rubric { .. } => {
                    seen_qtypes.insert("Rubric");
                }
            }
        }
        let fmt = req.render_format.unwrap_or_default();
        let parts = render_blocks(&req.blocks, fmt);
        let est = estimate_request_tokens(&parts, wire_question_bytes(req), 0);
        println!("preflight {label:<28} fmt={fmt:?} est_tokens={est}");
        total_est_tokens = total_est_tokens.saturating_add(est);
    }

    assert_eq!(seen_kinds.len(), 9, "expected all 9 InputBlock variants, got {seen_kinds:?}");
    assert_eq!(seen_qtypes.len(), 3, "expected all 3 DecisionQuestion types, got {seen_qtypes:?}");
    println!("TOTAL preflight estimated tokens = {total_est_tokens}");
    assert!(
        total_est_tokens <= CALIBRATION_MAX_TOTAL_TOKENS,
        "preflight estimated tokens {total_est_tokens} exceed BudgetLimits.max_total_tokens ({CALIBRATION_MAX_TOTAL_TOKENS})"
    );

    // Direct smoke checks on media generators.
    validate_png(&generate_solid_png(16, 16, [0, 255, 0]), 16, 16, [0, 255, 0]);
    validate_png(&generate_solid_png(16, 16, [255, 0, 0]), 16, 16, [255, 0, 0]);
    validate_pdf(&generate_verdict_pdf("VERDICT: APPROVED"), "VERDICT: APPROVED");
    validate_pdf(&generate_verdict_pdf("VERDICT: REJECTED"), "VERDICT: REJECTED");
}

#[test]
fn committed_live_goldens_match_probe_suite_and_replay_strictly() {
    let suite = build_probe_suite();
    let all = suite.all_requests();
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir.join("../brain-evals/fixtures/decide/live_goldens.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let goldens: BTreeMap<String, BTreeMap<String, DecisionAnswer>> =
        serde_json::from_str(&raw).expect("parse live_goldens.json");

    let expected_digests: BTreeSet<String> = all.iter().map(|(_, r)| r.request_digest()).collect();
    let actual_digests: BTreeSet<String> = goldens.keys().cloned().collect();
    assert_eq!(
        actual_digests, expected_digests,
        "live_goldens.json digest set drifted from build_probe_suite()"
    );

    let fp = brain_decide::FixtureProvider::new("fixture");
    for (label, req) in &all {
        let answers = goldens[&req.request_digest()].clone();
        fp.record_for_request(req, answers.clone())
            .unwrap_or_else(|e| panic!("{label} golden failed strict validation: {e}"));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (label, req) in &all {
        let expected = &goldens[&req.request_digest()];
        let replayed = rt
            .block_on(brain_decide::DecisionProvider::decide(&fp, req))
            .unwrap_or_else(|e| panic!("{label} golden replay failed: {e}"));
        assert_eq!(&replayed.answers, expected, "{label} replay mismatch");
    }
}

#[test]
fn budget_guard_blocks_follow_up_after_upward_reconciliation_at_17999() {
    // Preflight estimates alone cannot guarantee upstream billing ceilings; this
    // verifies that upward reconciliation against reported actuals blocks the
    // next dispatch once the inclusive 17,999-token ceiling would be exceeded.
    let guard = BudgetGuard::new(BudgetLimits {
        max_rpm: 30,
        max_tpm: 25_000,
        max_rpd: 20,
        max_total_tokens: CALIBRATION_MAX_TOTAL_TOKENS,
    });
    let r1 = guard.reserve(10_000).unwrap();
    r1.commit_actual(17_500);
    assert_eq!(guard.snapshot().total_tokens_used, 17_500);
    assert!(matches!(
        guard.reserve(500),
        Err(brain_decide::DecideError::BudgetExceeded(_))
    ));
}

#[tokio::test]
#[ignore = "live HTTP calibration against gemini-decision-2 using ~/.braind/gemini_api_key"]
async fn live_gemini_decision_2_calibration() {
    let suite = build_probe_suite();
    let limits = BudgetLimits {
        max_rpm: 30,
        max_tpm: 25_000,
        max_rpd: 20,
        max_total_tokens: CALIBRATION_MAX_TOTAL_TOKENS,
    };
    let budget = Arc::new(BudgetGuard::new(limits));
    let provider = GeminiDecisionsProvider::with_shared_budget(
        GeminiDecisionsConfig {
            budget: limits,
            ..Default::default()
        },
        Arc::clone(&budget),
    )
    .expect("failed to construct GeminiDecisionsProvider");

    let all = suite.all_requests();
    assert_eq!(all.len(), 14);

    let mut responses = BTreeMap::new();
    let mut goldens: BTreeMap<String, BTreeMap<String, DecisionAnswer>> = BTreeMap::new();
    let mut total_input_tokens = 0u64;
    let mut total_output_tokens = 0u64;
    let mut total_latency_ms = 0u64;

    println!("\n=== LIVE GEMINI-DECISION-2 CALIBRATION (14 requests) ===");
    println!(
        "{:<30} {:<15} {:>8} {:>7} {:>7}",
        "label", "format", "lat_ms", "in_tok", "out_tok"
    );

    for (label, req) in &all {
        let resp = provider
            .decide(req)
            .await
            .unwrap_or_else(|e| panic!("live call {label} failed (STOP, no retry): {e}"));
        assert_eq!(
            resp.usage.output_tokens, 0,
            "{label}: expected output_tokens == 0, got {}",
            resp.usage.output_tokens
        );
        total_input_tokens += resp.usage.input_tokens;
        assert!(
            total_input_tokens < 18_000,
            "cumulative actual input tokens {total_input_tokens} reached cap 18,000 after {label}"
        );
        total_output_tokens += resp.usage.output_tokens;
        total_latency_ms += resp.usage.latency_ms;
        println!(
            "{:<30} {:<15?} {:>8} {:>7} {:>7}",
            label, resp.render_format, resp.usage.latency_ms, resp.usage.input_tokens, resp.usage.output_tokens
        );
        goldens.insert(req.request_digest(), resp.answers.clone());
        responses.insert(label.clone(), resp);
    }

    let snap = budget.snapshot();
    println!(
        "\nTOTALS: requests=14 input_tokens={total_input_tokens} output_tokens={total_output_tokens} latency_ms={total_latency_ms} est_cost_usd=${:.6} budget_reserved_or_actual={}/{}",
        (total_input_tokens as f64) * 0.10 / 1_000_000.0,
        snap.total_tokens_used,
        snap.limits.max_total_tokens,
    );

    // Stage to a unique tempfile in the destination directory; retain its unique
    // path on assertion failure and atomically persist on success.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_path = manifest_dir.join("../brain-evals/fixtures/decide/live_goldens.json");
    let parent = out_path.parent().expect("fixtures/decide parent");
    std::fs::create_dir_all(parent).expect("create fixtures/decide dir");
    let json_text = serde_json::to_string_pretty(&goldens).expect("serialize live_goldens.json");
    let mut staging = tempfile::NamedTempFile::new_in(parent).expect("create unique staging file");
    std::io::Write::write_all(&mut staging, format!("{json_text}\n").as_bytes())
        .expect("write staging goldens");
    staging.as_file().sync_all().expect("sync staging goldens");

    // Report A/B comparison.
    let xml_resp = &responses[&format!("{}:xml", suite.ab_pair.id)];
    let json_resp = &responses[&format!("{}:json", suite.ab_pair.id)];
    println!("\n=== A/B RENDER FORMAT ({}) ===", suite.ab_pair.id);
    let mut xml_correct = 0usize;
    let mut json_correct = 0usize;
    let mut xml_conf_sum = 0.0f64;
    let mut json_conf_sum = 0.0f64;
    for exp in &suite.ab_pair.expectations {
        let qid = match exp {
            ExpectedAnswer::Boolean { qid, .. }
            | ExpectedAnswer::Choice { qid, .. }
            | ExpectedAnswer::RubricAtLeast { qid, .. } => *qid,
        };
        let (x_ok, x_conf) = check_expected(&xml_resp.answers[qid], *exp);
        let (j_ok, j_conf) = check_expected(&json_resp.answers[qid], *exp);
        xml_correct += usize::from(x_ok);
        json_correct += usize::from(j_ok);
        xml_conf_sum += x_conf;
        json_conf_sum += j_conf;
        println!(
            "  {qid:<18} XML: ok={x_ok:<5} conf={x_conf:.4} ans={:?}",
            xml_resp.answers[qid]
        );
        println!(
            "  {qid:<18} JSON: ok={j_ok:<5} conf={j_conf:.4} ans={:?}",
            json_resp.answers[qid]
        );
    }
    let n_exp = suite.ab_pair.expectations.len() as f64;
    println!(
        "  SUMMARY: XML={xml_correct}/{} mean_conf={:.4} in_tok={} | JSON={json_correct}/{} mean_conf={:.4} in_tok={}",
        suite.ab_pair.expectations.len(),
        xml_conf_sum / n_exp,
        xml_resp.usage.input_tokens,
        suite.ab_pair.expectations.len(),
        json_conf_sum / n_exp,
        json_resp.usage.input_tokens,
    );

    // Report and assert all 6 counterfactual pairs.
    println!("\n=== COUNTERFACTUAL MUTATION PAIRS ===");
    let mut failures = Vec::new();
    for cf in &suite.counterfactuals {
        let base = &responses[&format!("{}:{}", cf.id, cf.baseline_label)];
        let mutd = &responses[&format!("{}:{}", cf.id, cf.mutated_label)];
        println!("{} ({})", cf.id, cf.block_kinds);
        for assertion in &cf.assertions {
            match *assertion {
                CounterfactualAssertion::BooleanFlip {
                    qid,
                    baseline_true,
                    min_margin,
                } => {
                    let (p_base, a_base, c_base) = match base.answers[qid] {
                        DecisionAnswer::Boolean {
                            probability,
                            answer,
                            confidence,
                        } => (probability, answer, confidence),
                        ref other => panic!("{}: expected Boolean for {qid}, got {other:?}", cf.id),
                    };
                    let (p_mut, a_mut, c_mut) = match mutd.answers[qid] {
                        DecisionAnswer::Boolean {
                            probability,
                            answer,
                            confidence,
                        } => (probability, answer, confidence),
                        ref other => panic!("{}: expected Boolean for {qid}, got {other:?}", cf.id),
                    };
                    let signed_delta = if baseline_true {
                        p_base - p_mut
                    } else {
                        p_mut - p_base
                    };
                    let ok = a_base == baseline_true && a_mut == !baseline_true && signed_delta >= min_margin;
                    println!(
                        "  [bool] {qid:<26} base={p_base:.4}({a_base},c={c_base:.3}) mut={p_mut:.4}({a_mut},c={c_mut:.3}) signed_delta={signed_delta:+.4} ok={ok}"
                    );
                    if !ok {
                        failures.push(format!("{}.{qid}: bool flip failed (base={p_base:.4}, mut={p_mut:.4}, signed_delta={signed_delta:+.4})", cf.id));
                    }
                }
                CounterfactualAssertion::ChoiceFlip {
                    qid,
                    baseline_choice,
                    mutated_choice,
                    min_margin,
                } => {
                    let (sel_b, probs_b, c_b) = match &base.answers[qid] {
                        DecisionAnswer::Choice {
                            selected,
                            probabilities,
                            confidence,
                        } => (selected, probabilities, *confidence),
                        other => panic!("{}: expected Choice for {qid}, got {other:?}", cf.id),
                    };
                    let (sel_m, probs_m, c_m) = match &mutd.answers[qid] {
                        DecisionAnswer::Choice {
                            selected,
                            probabilities,
                            confidence,
                        } => (selected, probabilities, *confidence),
                        other => panic!("{}: expected Choice for {qid}, got {other:?}", cf.id),
                    };
                    let d_base = probs_b[baseline_choice] - probs_m[baseline_choice];
                    let d_mut = probs_m[mutated_choice] - probs_b[mutated_choice];
                    let ok = sel_b == baseline_choice
                        && sel_m == mutated_choice
                        && d_base >= min_margin
                        && d_mut >= min_margin;
                    println!(
                        "  [choice] {qid:<24} base={sel_b}(p={:.4},c={c_b:.3}) mut={sel_m}(p={:.4},c={c_m:.3}) d_base={d_base:+.4} d_mut={d_mut:+.4} ok={ok}",
                        probs_b[baseline_choice], probs_m[mutated_choice]
                    );
                    if !ok {
                        failures.push(format!(
                            "{}.{qid}: choice flip failed (base={sel_b}, mut={sel_m}, d_base={d_base:+.4}, d_mut={d_mut:+.4})",
                            cf.id
                        ));
                    }
                }
                CounterfactualAssertion::RubricShift {
                    qid,
                    expect_increase,
                    min_delta,
                } => {
                    let (s_b, t_b, c_b) = match base.answers[qid] {
                        DecisionAnswer::Rubric {
                            expected_score,
                            top_level,
                            confidence,
                            ..
                        } => (expected_score, top_level, confidence),
                        ref other => panic!("{}: expected Rubric for {qid}, got {other:?}", cf.id),
                    };
                    let (s_m, t_m, c_m) = match mutd.answers[qid] {
                        DecisionAnswer::Rubric {
                            expected_score,
                            top_level,
                            confidence,
                            ..
                        } => (expected_score, top_level, confidence),
                        ref other => panic!("{}: expected Rubric for {qid}, got {other:?}", cf.id),
                    };
                    let signed_delta = if expect_increase {
                        s_m - s_b
                    } else {
                        s_b - s_m
                    };
                    let ok = signed_delta >= min_delta;
                    println!(
                        "  [rubric] {qid:<24} base={s_b:.4}(top={t_b},c={c_b:.3}) mut={s_m:.4}(top={t_m},c={c_m:.3}) signed_delta={signed_delta:+.4} ok={ok}"
                    );
                    if !ok {
                        failures.push(format!(
                            "{}.{qid}: rubric shift failed (base={s_b:.4}, mut={s_m:.4}, signed_delta={signed_delta:+.4})",
                            cf.id
                        ));
                    }
                }
            }
        }
    }

    if !failures.is_empty() {
        let (_, retained_path) = staging.keep().expect("retain staging file");
        panic!(
            "counterfactual calibration assertions failed (staging retained at {}):\n{}",
            retained_path.display(),
            failures.join("\n")
        );
    }
    staging.persist(&out_path).expect("atomically promote live_goldens.json");
    println!("Promoted {} frozen entries to {}", goldens.len(), out_path.display());
}
