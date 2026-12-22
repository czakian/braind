use std::collections::BTreeMap;

use brain_decide::{
    DecideError, DecisionQuestion, DecisionRequest, InputBlock, MediaSource,
};
use serde_json::json;

fn valid_bool_question() -> BTreeMap<String, DecisionQuestion> {
    let mut q = BTreeMap::new();
    q.insert(
        "q1".into(),
        DecisionQuestion::Boolean {
            instructions: "Does it hold?".into(),
            true_description: None,
            false_description: None,
        },
    );
    q
}

fn valid_block() -> InputBlock {
    InputBlock::Prose {
        role: None,
        title: None,
        text: "Valid evidence.".into(),
    }
}

fn assert_invalid(req: &DecisionRequest, label: &str) {
    let err = req.validate().expect_err(&format!("{label} should fail"));
    assert!(
        matches!(err, DecideError::InvalidRequest(_)),
        "{label}: expected InvalidRequest, got {err:?}"
    );
}

#[test]
fn input_block_validation_rejects_every_malformed_kind() {
    let cases: Vec<(&str, InputBlock)> = vec![
        (
            "empty prose",
            InputBlock::Prose {
                role: None,
                title: None,
                text: "   ".into(),
            },
        ),
        (
            "empty code path",
            InputBlock::Code {
                path: "".into(),
                sha256: None,
                language: "rust".into(),
                symbol: None,
                source: "fn f() {}".into(),
                traits: None,
            },
        ),
        (
            "empty code language",
            InputBlock::Code {
                path: "a.rs".into(),
                sha256: None,
                language: " ".into(),
                symbol: None,
                source: "fn f() {}".into(),
                traits: None,
            },
        ),
        (
            "empty code source",
            InputBlock::Code {
                path: "a.rs".into(),
                sha256: None,
                language: "rust".into(),
                symbol: None,
                source: "\n\t".into(),
                traits: None,
            },
        ),
        (
            "empty diff path",
            InputBlock::Diff {
                path: "".into(),
                base_sha: None,
                head_sha: None,
                summary: None,
                unified_diff: "+line".into(),
            },
        ),
        (
            "empty diff body",
            InputBlock::Diff {
                path: "a.rs".into(),
                base_sha: None,
                head_sha: None,
                summary: None,
                unified_diff: " ".into(),
            },
        ),
        (
            "empty spec statement",
            InputBlock::Spec {
                id: None,
                domain: None,
                quantifier: None,
                statement: "".into(),
                assumptions: vec![],
                counterexample_or_boundary: None,
            },
        ),
        (
            "empty record reference",
            InputBlock::Record {
                reference: "".into(),
                record_kind: "fact".into(),
                title: "T".into(),
                confidence: None,
                body: "B".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "empty record title",
            InputBlock::Record {
                reference: "braind:01ABC".into(),
                record_kind: "fact".into(),
                title: " ".into(),
                confidence: None,
                body: "B".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "empty record body",
            InputBlock::Record {
                reference: "braind:01ABC".into(),
                record_kind: "fact".into(),
                title: "T".into(),
                confidence: None,
                body: "".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "empty record kind",
            InputBlock::Record {
                reference: "braind:01ABC".into(),
                record_kind: "  ".into(),
                title: "T".into(),
                confidence: None,
                body: "B".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "record confidence out of range",
            InputBlock::Record {
                reference: "braind:01ABC".into(),
                record_kind: "fact".into(),
                title: "T".into(),
                confidence: Some(1.2),
                body: "B".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "record confidence NaN",
            InputBlock::Record {
                reference: "braind:01ABC".into(),
                record_kind: "fact".into(),
                title: "T".into(),
                confidence: Some(f64::NAN),
                body: "B".into(),
                evidence_refs: vec![],
            },
        ),
        (
            "table blank column name",
            InputBlock::Table {
                name: "t".into(),
                schema_note: None,
                columns: vec!["a".into(), "  ".into()],
                rows: vec![],
            },
        ),
        (
            "image wrong mime family",
            InputBlock::Image {
                label: None,
                mime_type: "application/pdf".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.pdf".into(),
                },
            },
        ),
        (
            "image unsupported uri scheme",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "file:///etc/passwd".into(),
                },
            },
        ),
        (
            "image empty authority uri",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "https:///path.png".into(),
                },
            },
        ),
        (
            "image gs empty object",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "gs:///object.png".into(),
                },
            },
        ),
        (
            "image invalid port",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com:99999/a.png".into(),
                },
            },
        ),
        (
            "image invalid bracketed host",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "https://[::1]:bad/a.png".into(),
                },
            },
        ),
        (
            "image extra colon authority",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "https://host:1:2/a.png".into(),
                },
            },
        ),
        (
            "image gs query only",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "gs://bucket?query".into(),
                },
            },
        ),
        (
            "image gs fragment only",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "gs://bucket#frag".into(),
                },
            },
        ),
        (
            "image untrimmed mime",
            InputBlock::Image {
                label: None,
                mime_type: " image/png ".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.png".into(),
                },
            },
        ),
        (
            "image invalid mime subtype chars",
            InputBlock::Image {
                label: None,
                mime_type: "image/png;x=1".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.png".into(),
                },
            },
        ),
        (
            "document wrong mime family",
            InputBlock::Document {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.png".into(),
                },
            },
        ),
        (
            "empty command_output command",
            InputBlock::CommandOutput {
                command: "".into(),
                exit_code: Some(0),
                summary: "ok".into(),
                output_excerpt: None,
            },
        ),
        (
            "empty command_output summary",
            InputBlock::CommandOutput {
                command: "cargo test".into(),
                exit_code: Some(0),
                summary: "  ".into(),
                output_excerpt: None,
            },
        ),
        (
            "empty table name",
            InputBlock::Table {
                name: "".into(),
                schema_note: None,
                columns: vec!["a".into()],
                rows: vec![],
            },
        ),
        (
            "empty table columns",
            InputBlock::Table {
                name: "t".into(),
                schema_note: None,
                columns: vec![],
                rows: vec![],
            },
        ),
        (
            "table row column mismatch",
            InputBlock::Table {
                name: "t".into(),
                schema_note: None,
                columns: vec!["a".into(), "b".into()],
                rows: vec![vec![json!(1)]],
            },
        ),
        (
            "image invalid mime",
            InputBlock::Image {
                label: None,
                mime_type: "png".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.png".into(),
                },
            },
        ),
        (
            "image empty base64",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Base64 { data: "  ".into() },
            },
        ),
        (
            "image invalid base64",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Base64 {
                    data: "!!!not-base64!!!".into(),
                },
            },
        ),
        (
            "image empty uri",
            InputBlock::Image {
                label: None,
                mime_type: "image/png".into(),
                source: MediaSource::Uri { uri: "".into() },
            },
        ),
        (
            "document invalid mime",
            InputBlock::Document {
                label: None,
                mime_type: "".into(),
                source: MediaSource::Uri {
                    uri: "https://example.com/a.pdf".into(),
                },
            },
        ),
        (
            "document invalid base64",
            InputBlock::Document {
                label: None,
                mime_type: "application/pdf".into(),
                source: MediaSource::Base64 {
                    data: "***bad***".into(),
                },
            },
        ),
        (
            "document empty uri",
            InputBlock::Document {
                label: None,
                mime_type: "application/pdf".into(),
                source: MediaSource::Uri { uri: " ".into() },
            },
        ),
    ];

    for (label, block) in cases {
        let req = DecisionRequest {
            blocks: vec![block],
            questions: valid_bool_question(),
            render_format: None,
        };
        assert_invalid(&req, label);
    }
}

#[test]
fn request_and_question_validation_enforce_bounds_and_identifiers() {
    // Empty blocks
    assert_invalid(
        &DecisionRequest {
            blocks: vec![],
            questions: valid_bool_question(),
            render_format: None,
        },
        "empty blocks",
    );
    // Empty questions
    assert_invalid(
        &DecisionRequest {
            blocks: vec![valid_block()],
            questions: BTreeMap::new(),
            render_format: None,
        },
        "empty questions",
    );
    // Too many questions (1001)
    let mut too_many = BTreeMap::new();
    for i in 0..1001 {
        too_many.insert(
            format!("q{i}"),
            DecisionQuestion::Boolean {
                instructions: "ok?".into(),
                true_description: None,
                false_description: None,
            },
        );
    }
    assert_invalid(
        &DecisionRequest {
            blocks: vec![valid_block()],
            questions: too_many,
            render_format: None,
        },
        "1001 questions",
    );
    // Bad question IDs
    for bad_id in ["", " leading", "trailing ", "has\nctrl"] {
        let mut qs = BTreeMap::new();
        qs.insert(
            bad_id.into(),
            DecisionQuestion::Boolean {
                instructions: "ok?".into(),
                true_description: None,
                false_description: None,
            },
        );
        assert_invalid(
            &DecisionRequest {
                blocks: vec![valid_block()],
                questions: qs,
                render_format: None,
            },
            &format!("bad question id {bad_id:?}"),
        );
    }
    // Empty instructions
    let mut qs = BTreeMap::new();
    qs.insert(
        "q".into(),
        DecisionQuestion::Boolean {
            instructions: "  ".into(),
            true_description: None,
            false_description: None,
        },
    );
    assert_invalid(
        &DecisionRequest {
            blocks: vec![valid_block()],
            questions: qs,
            render_format: None,
        },
        "empty boolean instructions",
    );
    // Choice option bounds (<2, >255) and bad keys
    let mut one_opt = BTreeMap::new();
    one_opt.insert("only".into(), "desc".into());
    let mut qs = BTreeMap::new();
    qs.insert(
        "c".into(),
        DecisionQuestion::Choice {
            instructions: "pick".into(),
            options: one_opt,
        },
    );
    assert_invalid(
        &DecisionRequest {
            blocks: vec![valid_block()],
            questions: qs,
            render_format: None,
        },
        "choice with 1 option",
    );
    let mut many_opts = BTreeMap::new();
    for i in 0..256 {
        many_opts.insert(format!("o{i:03}"), String::new());
    }
    let mut qs = BTreeMap::new();
    qs.insert(
        "c".into(),
        DecisionQuestion::Choice {
            instructions: "pick".into(),
            options: many_opts,
        },
    );
    assert_invalid(
        &DecisionRequest {
            blocks: vec![valid_block()],
            questions: qs,
            render_format: None,
        },
        "choice with 256 options",
    );
    for bad_key in ["", " lead", "trail ", "ctrl\tchar"] {
        let mut opts = BTreeMap::new();
        opts.insert("ok".into(), "".into());
        opts.insert(bad_key.into(), "".into());
        let mut qs = BTreeMap::new();
        qs.insert(
            "c".into(),
            DecisionQuestion::Choice {
                instructions: "pick".into(),
                options: opts,
            },
        );
        assert_invalid(
            &DecisionRequest {
                blocks: vec![valid_block()],
                questions: qs,
                render_format: None,
            },
            &format!("choice bad key {bad_key:?}"),
        );
    }
    // Rubric level bounds (<2, >255) and empty level
    for (label, levels) in [
        ("rubric 1 level", vec!["only".into()]),
        ("rubric 256 levels", (0..256).map(|i| format!("l{i}")).collect()),
        ("rubric empty level", vec!["low".into(), "  ".into()]),
    ] {
        let mut qs = BTreeMap::new();
        qs.insert(
            "r".into(),
            DecisionQuestion::Rubric {
                instructions: "rate".into(),
                levels,
            },
        );
        assert_invalid(
            &DecisionRequest {
                blocks: vec![valid_block()],
                questions: qs,
                render_format: None,
            },
            label,
        );
    }
    // Valid boundary: 2 options, 255 options, 255 levels, empty choice description
    let mut max_opts = BTreeMap::new();
    for i in 0..255 {
        max_opts.insert(format!("o{i:03}"), String::new());
    }
    let mut qs = BTreeMap::new();
    qs.insert(
        "c".into(),
        DecisionQuestion::Choice {
            instructions: "pick".into(),
            options: max_opts,
        },
    );
    qs.insert(
        "r".into(),
        DecisionQuestion::Rubric {
            instructions: "rate".into(),
            levels: (0..255).map(|i| format!("l{i}")).collect(),
        },
    );
    DecisionRequest {
        blocks: vec![valid_block()],
        questions: qs,
        render_format: None,
    }
    .validate()
    .expect("255 options and 255 levels should be valid");
}
