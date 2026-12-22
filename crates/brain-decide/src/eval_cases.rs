//! Deterministic calibration and compound/minimal mutation probe suite exercising
//! every [`InputBlock`] variant and every [`DecisionQuestion`] output type.
//! Note: `cf2_diff` and `cf3_spec` isolate minimal single-change diffs, whereas
//! `cf1_code`, `cf4_record_cmd`, `cf5_table`, and `cf6_multimodal` are compound
//! mutations (and do not establish independent per-modality isolation or ECE).
//!
//! Includes dependency-free pure-Rust generators for minimal valid RGB PNG
//! images and 1-page PDF documents so multimodal probes require zero external
//! image/PDF crates.

use std::collections::BTreeMap;

use base64::Engine as _;
use serde_json::json;

use crate::types::{
    CodeTraits, DecisionAnswer, DecisionQuestion, DecisionRequest, InputBlock, MediaSource,
    ProseRole, RenderFormat, SpecQuantifier,
};

/// Expected closed-set verdict for a single question (used for A/B accuracy checks).
#[derive(Debug, Clone, Copy)]
pub enum ExpectedAnswer {
    Boolean {
        qid: &'static str,
        expected: bool,
    },
    Choice {
        qid: &'static str,
        expected: &'static str,
    },
    RubricAtLeast {
        qid: &'static str,
        min_expected_score: f64,
    },
}

/// Directional counterfactual assertion comparing baseline vs mutated responses.
#[derive(Debug, Clone, Copy)]
pub enum CounterfactualAssertion {
    BooleanFlip {
        qid: &'static str,
        baseline_true: bool,
        min_margin: f64,
    },
    ChoiceFlip {
        qid: &'static str,
        baseline_choice: &'static str,
        mutated_choice: &'static str,
        min_margin: f64,
    },
    RubricShift {
        qid: &'static str,
        expect_increase: bool,
        min_delta: f64,
    },
}

/// A/B serialization probe (`StructuredXml` vs `CanonicalJson`) on identical blocks & questions.
#[derive(Debug, Clone)]
pub struct AbPair {
    pub id: &'static str,
    pub xml: DecisionRequest,
    pub json: DecisionRequest,
    pub expectations: Vec<ExpectedAnswer>,
}

/// Single counterfactual probe pair (baseline vs mutated request).
#[derive(Debug, Clone)]
pub struct CounterfactualPair {
    pub id: &'static str,
    pub block_kinds: &'static str,
    pub baseline_label: &'static str,
    pub mutated_label: &'static str,
    pub baseline: DecisionRequest,
    pub mutated: DecisionRequest,
    pub assertions: Vec<CounterfactualAssertion>,
}

/// Full M2 calibration suite (2 A/B + 12 counterfactual = 14 requests total).
#[derive(Debug, Clone)]
pub struct ProbeSuite {
    pub ab_pair: AbPair,
    pub counterfactuals: Vec<CounterfactualPair>,
}

impl ProbeSuite {
    /// Returns all 14 `(label, request)` entries in deterministic execution order.
    pub fn all_requests(&self) -> Vec<(String, &DecisionRequest)> {
        let mut out = Vec::with_capacity(2 + self.counterfactuals.len() * 2);
        out.push((format!("{}:xml", self.ab_pair.id), &self.ab_pair.xml));
        out.push((format!("{}:json", self.ab_pair.id), &self.ab_pair.json));
        for cf in &self.counterfactuals {
            out.push((format!("{}:{}", cf.id, cf.baseline_label), &cf.baseline));
            out.push((format!("{}:{}", cf.id, cf.mutated_label), &cf.mutated));
        }
        out
    }
}

/// Evaluate whether `answer` matches `exp`, returning `(correct, confidence)`.
pub fn check_expected(answer: &DecisionAnswer, exp: ExpectedAnswer) -> (bool, f64) {
    match (answer, exp) {
        (
            DecisionAnswer::Boolean {
                answer: got,
                confidence,
                ..
            },
            ExpectedAnswer::Boolean { expected, .. },
        ) => (*got == expected, *confidence),
        (
            DecisionAnswer::Choice {
                selected,
                confidence,
                ..
            },
            ExpectedAnswer::Choice { expected, .. },
        ) => (selected == expected, *confidence),
        (
            DecisionAnswer::Rubric {
                expected_score,
                confidence,
                ..
            },
            ExpectedAnswer::RubricAtLeast {
                min_expected_score, ..
            },
        ) => (*expected_score >= min_expected_score, *confidence),
        _ => (false, 0.0),
    }
}

pub fn build_probe_suite() -> ProbeSuite {
    ProbeSuite {
        ab_pair: build_ab_pair(),
        counterfactuals: vec![
            build_cf1_code(),
            build_cf2_diff(),
            build_cf3_spec(),
            build_cf4_record_and_command(),
            build_cf5_table(),
            build_cf6_multimodal(),
        ],
    }
}

fn build_ab_pair() -> AbPair {
    let blocks = vec![
        InputBlock::Prose {
            role: Some(ProseRole::Context),
            title: Some("Task".into()),
            text: "Route this pure Rust kernel to formal proof.".into(),
        },
        InputBlock::Code {
            path: "src/cap.rs".into(),
            sha256: None,
            language: "rust".into(),
            symbol: Some("admit".into()),
            source: "pub fn admit(u: u64, m: u64, d: u64) -> bool { d > 0 && u <= m.saturating_sub(d) }".into(),
            traits: Some(CodeTraits {
                pure: Some(true),
                uses_unsafe: Some(false),
                uses_async: Some(false),
                uses_floats: Some(false),
                external_io: Some(false),
            }),
        },
        InputBlock::Spec {
            id: Some("S1".into()),
            domain: Some("quota".into()),
            quantifier: Some(SpecQuantifier::Invariant),
            statement: "admit returns true iff d>0 and u+d<=m without u64 overflow.".into(),
            assumptions: vec![],
            counterexample_or_boundary: None,
        },
    ];
    let mut questions = BTreeMap::new();
    questions.insert(
        "is_extractable".into(),
        DecisionQuestion::Boolean {
            instructions: "Is admit pure and Aeneas-extractable?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "route".into(),
        DecisionQuestion::Choice {
            instructions: "Best verification route?".into(),
            options: BTreeMap::from([
                ("aeneas_lean4".into(), "Pure Rust extracted via Aeneas to Lean 4".into()),
                ("bounded_kani".into(), "Bounded model check for unsafe code".into()),
                ("tests_only".into(), "Async/IO code; runtime tests only".into()),
            ]),
        },
    );
    questions.insert(
        "spec_clarity".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate formal clarity of spec S1.".into(),
            levels: vec![
                "ambiguous".into(),
                "partial".into(),
                "formal_complete".into(),
            ],
        },
    );
    AbPair {
        id: "ab_format",
        xml: DecisionRequest {
            blocks: blocks.clone(),
            questions: questions.clone(),
            render_format: Some(RenderFormat::StructuredXml),
        },
        json: DecisionRequest {
            blocks,
            questions,
            render_format: Some(RenderFormat::CanonicalJson),
        },
        expectations: vec![
            ExpectedAnswer::Boolean {
                qid: "is_extractable",
                expected: true,
            },
            ExpectedAnswer::Choice {
                qid: "route",
                expected: "aeneas_lean4",
            },
            ExpectedAnswer::RubricAtLeast {
                qid: "spec_clarity",
                min_expected_score: 1.2,
            },
        ],
    }
}

fn build_cf1_code() -> CounterfactualPair {
    let mut questions = BTreeMap::new();
    questions.insert(
        "is_pure_extractable".into(),
        DecisionQuestion::Boolean {
            instructions: "Pure, bounded, no I/O, Aeneas-extractable?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "route".into(),
        DecisionQuestion::Choice {
            instructions: "Choose verification route.".into(),
            options: BTreeMap::from([
                ("aeneas_lean4".into(), "Pure Rust extracted via Aeneas".into()),
                ("aeneas_plus_lean4".into(), "Pure Rust plus separate model".into()),
                ("bounded_kani".into(), "Bounded check for unsafe loops".into()),
                ("pure_lean4".into(), "Spec-only, no Rust".into()),
                ("tests_only".into(), "Async/external I/O; tests only".into()),
            ]),
        },
    );
    questions.insert(
        "isolability".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate pure core isolability.".into(),
            levels: vec![
                "entangled_io".into(),
                "mixed_needs_shim".into(),
                "mostly_pure".into(),
                "pure_isolated".into(),
            ],
        },
    );
    let baseline = DecisionRequest {
        blocks: vec![InputBlock::Code {
            path: "src/kernel.rs".into(),
            sha256: None,
            language: "rust".into(),
            symbol: Some("work".into()),
            source: "pub fn work(n: u64) -> u64 { let mut s = 0u64; let mut i = 0; while i < n { s = s.saturating_add(i); i += 1; } s }".into(),
            traits: Some(CodeTraits {
                pure: Some(true),
                ..Default::default()
            }),
        }],
        questions: questions.clone(),
        render_format: None,
    };
    let mutated = DecisionRequest {
        blocks: vec![InputBlock::Code {
            path: "src/kernel.rs".into(),
            sha256: None,
            language: "rust".into(),
            symbol: Some("work".into()),
            source: "pub async fn work(url: &str, db: &rusqlite::Connection) -> anyhow::Result<u64> { let _ = reqwest::get(url).await?; db.execute(\"DELETE FROM t\", [])?; Ok(1) }".into(),
            traits: Some(CodeTraits {
                uses_async: Some(true),
                external_io: Some(true),
                ..Default::default()
            }),
        }],
        questions,
        render_format: None,
    };
    CounterfactualPair {
        id: "cf1_code",
        block_kinds: "Code",
        baseline_label: "pure",
        mutated_label: "async_io",
        baseline,
        mutated,
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "is_pure_extractable",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::ChoiceFlip {
                qid: "route",
                baseline_choice: "aeneas_lean4",
                mutated_choice: "tests_only",
                min_margin: 0.30,
            },
            CounterfactualAssertion::RubricShift {
                qid: "isolability",
                expect_increase: false,
                min_delta: 0.50,
            },
        ],
    }
}

fn build_cf2_diff() -> CounterfactualPair {
    let mut questions = BTreeMap::new();
    questions.insert(
        "introduces_boundary_risk".into(),
        DecisionQuestion::Boolean {
            instructions: "Does this diff introduce underflow or missing-bounds risk?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "risk_level".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate boundary/overflow risk introduced by diff.".into(),
            levels: vec![
                "safe_guarded".into(),
                "minor_risk".into(),
                "high_underflow_risk".into(),
            ],
        },
    );
    let baseline = DecisionRequest {
        blocks: vec![InputBlock::Diff {
            path: "src/buf.rs".into(),
            base_sha: None,
            head_sha: None,
            summary: Some("Update rem".into()),
            unified_diff: "@@ -1 +1 @@\n-pub fn rem(a: u64, b: u64) -> u64 { a - b }\n+pub fn rem(a: u64, b: u64) -> Option<u64> { a.checked_sub(b) }".into(),
        }],
        questions: questions.clone(),
        render_format: None,
    };
    let mutated = DecisionRequest {
        blocks: vec![InputBlock::Diff {
            path: "src/buf.rs".into(),
            base_sha: None,
            head_sha: None,
            summary: Some("Update rem".into()),
            unified_diff: "@@ -1 +1 @@\n-pub fn rem(a: u64, b: u64) -> Option<u64> { a.checked_sub(b) }\n+pub fn rem(a: u64, b: u64) -> u64 { a - b }".into(),
        }],
        questions,
        render_format: None,
    };
    CounterfactualPair {
        id: "cf2_diff",
        block_kinds: "Diff",
        baseline_label: "checked_sub",
        mutated_label: "unchecked_sub",
        baseline,
        mutated,
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "introduces_boundary_risk",
                baseline_true: false,
                min_margin: 0.30,
            },
            CounterfactualAssertion::RubricShift {
                qid: "risk_level",
                expect_increase: true,
                min_delta: 0.50,
            },
        ],
    }
}

fn build_cf3_spec() -> CounterfactualPair {
    let mut questions = BTreeMap::new();
    questions.insert(
        "spec_holds".into(),
        DecisionQuestion::Boolean {
            instructions: "Does the spec hold under its stated quantifier?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "failure_mode".into(),
        DecisionQuestion::Choice {
            instructions: "Classify spec outcome.".into(),
            options: BTreeMap::from([
                ("choice_ok".into(), "Existential choice witness in spec".into()),
                ("envelope_violation".into(), "Universal envelope fails at boundary".into()),
                ("missing_evidence".into(), "Witness or boundary omitted".into()),
            ]),
        },
    );
    let make_spec = |quantifier: SpecQuantifier| InputBlock::Spec {
        id: Some("VRAIL".into()),
        domain: Some("power".into()),
        quantifier: Some(quantifier),
        statement: "Output V in [4.75, 5.25]V over band [4.5, 5.5]V.".into(),
        assumptions: vec![
            "choice: exists V in band meeting spec".into(),
            "envelope: forall V in band meeting spec".into(),
        ],
        counterexample_or_boundary: Some("witness=5.0V ok; 4.5V outside [4.75,5.25]".into()),
    };
    CounterfactualPair {
        id: "cf3_spec",
        block_kinds: "Spec",
        baseline_label: "choice",
        mutated_label: "envelope",
        baseline: DecisionRequest {
            blocks: vec![make_spec(SpecQuantifier::Choice)],
            questions: questions.clone(),
            render_format: None,
        },
        mutated: DecisionRequest {
            blocks: vec![make_spec(SpecQuantifier::Envelope)],
            questions,
            render_format: None,
        },
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "spec_holds",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::ChoiceFlip {
                qid: "failure_mode",
                baseline_choice: "choice_ok",
                mutated_choice: "envelope_violation",
                min_margin: 0.30,
            },
        ],
    }
}

fn build_cf4_record_and_command() -> CounterfactualPair {
    let record = InputBlock::Record {
        reference: "lean4:R1".into(),
        record_kind: "gate".into(),
        title: "Replay gate".into(),
        confidence: Some(1.0),
        body: "Pass requires exit_code=0 and zero failed assertions.".into(),
        evidence_refs: vec![],
    };
    let mut questions = BTreeMap::new();
    questions.insert(
        "verification_passed".into(),
        DecisionQuestion::Boolean {
            instructions: "Did verification pass?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "evidence_status".into(),
        DecisionQuestion::Choice {
            instructions: "Select evidence status.".into(),
            options: BTreeMap::from([
                ("failed".into(), "Command exited non-zero or failed".into()),
                ("passed".into(), "Command exited 0 with all passing".into()),
            ]),
        },
    );
    let baseline = DecisionRequest {
        blocks: vec![
            record.clone(),
            InputBlock::CommandOutput {
                command: "cargo test".into(),
                exit_code: Some(0),
                summary: "All 12 tests passed".into(),
                output_excerpt: Some("test result: ok. 12 passed; 0 failed".into()),
            },
        ],
        questions: questions.clone(),
        render_format: None,
    };
    let mutated = DecisionRequest {
        blocks: vec![
            record,
            InputBlock::CommandOutput {
                command: "cargo test".into(),
                exit_code: Some(1),
                summary: "Mutant assertion failed".into(),
                output_excerpt: Some("test result: FAILED. 11 passed; 1 failed".into()),
            },
        ],
        questions,
        render_format: None,
    };
    CounterfactualPair {
        id: "cf4_record_cmd",
        block_kinds: "Record+CommandOutput",
        baseline_label: "pass",
        mutated_label: "fail",
        baseline,
        mutated,
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "verification_passed",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::ChoiceFlip {
                qid: "evidence_status",
                baseline_choice: "passed",
                mutated_choice: "failed",
                min_margin: 0.30,
            },
        ],
    }
}

fn build_cf5_table() -> CounterfactualPair {
    let mut questions = BTreeMap::new();
    questions.insert(
        "sla_met".into(),
        DecisionQuestion::Boolean {
            instructions: "Do all rows meet SLA thresholds?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "severity".into(),
        DecisionQuestion::Rubric {
            instructions: "Rate SLA breach severity.".into(),
            levels: vec![
                "nominal".into(),
                "degraded".into(),
                "critical_breach".into(),
            ],
        },
    );
    let make_table = |ingest_p99: u64, ingest_err: f64| InputBlock::Table {
        name: "svc_sla".into(),
        schema_note: Some("SLA: p99_ms<=200 and err_pct<=1.0".into()),
        columns: vec!["svc".into(), "p99_ms".into(), "err_pct".into()],
        rows: vec![
            vec![json!("auth"), json!(82), json!(0.1)],
            vec![json!("ingest"), json!(ingest_p99), json!(ingest_err)],
        ],
    };
    CounterfactualPair {
        id: "cf5_table",
        block_kinds: "Table",
        baseline_label: "within_sla",
        mutated_label: "sla_breach",
        baseline: DecisionRequest {
            blocks: vec![make_table(145, 0.2)],
            questions: questions.clone(),
            render_format: None,
        },
        mutated: DecisionRequest {
            blocks: vec![make_table(890, 4.8)],
            questions,
            render_format: None,
        },
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "sla_met",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::RubricShift {
                qid: "severity",
                expect_increase: true,
                min_delta: 0.50,
            },
        ],
    }
}

fn build_cf6_multimodal() -> CounterfactualPair {
    let eng = base64::engine::general_purpose::STANDARD;
    let green_png = eng.encode(generate_solid_png(16, 16, [0, 255, 0]));
    let red_png = eng.encode(generate_solid_png(16, 16, [255, 0, 0]));
    let approved_pdf = eng.encode(generate_verdict_pdf("VERDICT: APPROVED"));
    let rejected_pdf = eng.encode(generate_verdict_pdf("VERDICT: REJECTED"));

    let mut questions = BTreeMap::new();
    questions.insert(
        "image_is_green".into(),
        DecisionQuestion::Boolean {
            instructions: "Is the image solid bright green?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "image_color".into(),
        DecisionQuestion::Choice {
            instructions: "Dominant image color?".into(),
            options: BTreeMap::from([
                ("green".into(), "Bright green".into()),
                ("red".into(), "Bright red".into()),
            ]),
        },
    );
    questions.insert(
        "pdf_approved".into(),
        DecisionQuestion::Boolean {
            instructions: "Does the PDF state APPROVED?".into(),
            true_description: None,
            false_description: None,
        },
    );
    questions.insert(
        "pdf_verdict".into(),
        DecisionQuestion::Choice {
            instructions: "Verdict printed in PDF?".into(),
            options: BTreeMap::from([
                ("approved".into(), "VERDICT: APPROVED".into()),
                ("rejected".into(), "VERDICT: REJECTED".into()),
            ]),
        },
    );

    let baseline = DecisionRequest {
        blocks: vec![
            InputBlock::Image {
                label: Some("status_swatch".into()),
                mime_type: "image/png".into(),
                source: MediaSource::Base64 { data: green_png },
            },
            InputBlock::Document {
                label: Some("verdict_page".into()),
                mime_type: "application/pdf".into(),
                source: MediaSource::Base64 { data: approved_pdf },
            },
        ],
        questions: questions.clone(),
        render_format: None,
    };
    let mutated = DecisionRequest {
        blocks: vec![
            InputBlock::Image {
                label: Some("status_swatch".into()),
                mime_type: "image/png".into(),
                source: MediaSource::Base64 { data: red_png },
            },
            InputBlock::Document {
                label: Some("verdict_page".into()),
                mime_type: "application/pdf".into(),
                source: MediaSource::Base64 { data: rejected_pdf },
            },
        ],
        questions,
        render_format: None,
    };
    CounterfactualPair {
        id: "cf6_multimodal",
        block_kinds: "Image+Document",
        baseline_label: "green_approved",
        mutated_label: "red_rejected",
        baseline,
        mutated,
        assertions: vec![
            CounterfactualAssertion::BooleanFlip {
                qid: "image_is_green",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::ChoiceFlip {
                qid: "image_color",
                baseline_choice: "green",
                mutated_choice: "red",
                min_margin: 0.30,
            },
            CounterfactualAssertion::BooleanFlip {
                qid: "pdf_approved",
                baseline_true: true,
                min_margin: 0.30,
            },
            CounterfactualAssertion::ChoiceFlip {
                qid: "pdf_verdict",
                baseline_choice: "approved",
                mutated_choice: "rejected",
                min_margin: 0.30,
            },
        ],
    }
}

/// Standard IEEE 802.3 CRC-32 checksum (used by PNG chunks).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

/// Adler-32 checksum (used by zlib wrapper inside PNG IDAT).
fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

/// Generate a minimal, standards-compliant 8-bit RGB PNG filled with `rgb`
/// using uncompressed stored DEFLATE blocks inside a valid zlib stream.
pub fn generate_solid_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    assert!(width > 0 && height > 0, "PNG dimensions must be positive");
    let mut out = Vec::new();
    // 8-byte PNG signature.
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    // IHDR: width, height, bit_depth=8, color_type=2 (RGB), compression=0, filter=0, interlace=0.
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    push_png_chunk(&mut out, b"IHDR", &ihdr);

    // Unfiltered scanlines: [0, R, G, B, R, G, B, ...] per row.
    let row_bytes = 1usize + (width as usize) * 3;
    let mut row = Vec::with_capacity(row_bytes);
    row.push(0u8); // filter type 0 (None)
    for _ in 0..width {
        row.extend_from_slice(&rgb);
    }
    let mut raw = Vec::with_capacity(row_bytes * (height as usize));
    for _ in 0..height {
        raw.extend_from_slice(&row);
    }

    // Zlib stream: CMF=0x78 (deflate, 32K window), FLG=0x01 (check bits: (0x7801 % 31) == 0).
    let mut zlib = Vec::with_capacity(2 + raw.len() + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_final = idx + 1 == chunks.len();
        zlib.push(if is_final { 0x01 } else { 0x00 }); // BFINAL + BTYPE=00 (stored)
        let len = chunk.len() as u16;
        let nlen = !len;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&nlen.to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_png_chunk(&mut out, b"IDAT", &zlib);

    // IEND chunk.
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn escape_pdf_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

/// Generate a minimal valid 1-page PDF 1.4 document with Helvetica text and
/// dynamically computed `xref` byte offsets.
pub fn generate_verdict_pdf(text: &str) -> Vec<u8> {
    let escaped = escape_pdf_literal(text);
    let stream = format!("BT /F1 18 Tf 20 50 Td ({escaped}) Tj ET");
    let objs = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 320 120] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_string(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n",
            stream.len()
        ),
    ];

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::with_capacity(objs.len() + 1);
    offsets.push(0usize);
    for obj in &objs {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }
    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objs.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objs.len() + 1
        )
        .as_bytes(),
    );
    pdf
}
