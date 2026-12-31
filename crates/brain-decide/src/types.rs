//! Typed input data blocks, closed-set questions, and calibrated answers.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{DecideError, Result};

pub const MAX_QUESTIONS_PER_BATCH: usize = 1000;
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 255;
/// OpenAI `DecisionInputJSON` limits (`openai_decisions_create_ref.md`).
pub const MAX_INPUT_JSON_DEPTH: usize = 32;
pub const MAX_INPUT_JSON_VALUES: usize = 10_000;
pub const MAX_INPUT_JSON_BYTES: usize = 262_144;

/// Allowlist of document MIME types matching `google-genai 3.12.0` `DocumentContentMimeType`.
pub const ALLOWED_DOCUMENT_MIMES: &[&str] = &[
    "application/pdf",
    "text/csv",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.ms-powerpoint",
    "application/vnd.oasis.opendocument.presentation",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
    "application/vnd.oasis.opendocument.text",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.ms-excel",
    "application/vnd.oasis.opendocument.spreadsheet",
];

/// How structured `InputBlock`s are serialized into text segments for the
/// decision model. We support two deterministic formats so `brain-evals`
/// can empirically A/B compare them on live `gemini-decision-2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum RenderFormat {
    /// XML-delimited typed sections with explicit attribute headers and
    /// Markdown tables for tabular blocks.
    #[default]
    StructuredXml,
    /// Canonical JSON objects per block.
    CanonicalJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProseRole {
    Context,
    Question,
    Constraint,
    Background,
}

impl ProseRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Question => "question",
            Self::Constraint => "constraint",
            Self::Background => "background",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct CodeTraits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pure: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_unsafe: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_async: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_floats: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_io: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpecQuantifier {
    Invariant,
    Envelope,
    Choice,
    Refinement,
    Termination,
}

impl SpecQuantifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invariant => "invariant",
            Self::Envelope => "envelope",
            Self::Choice => "choice",
            Self::Refinement => "refinement",
            Self::Termination => "termination",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "encoding", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaSource {
    Base64 { data: String },
    Uri { uri: String },
}

/// Well-formed, typed input blocks accepted by `brains.decide` and composed
/// inside `VerificationBundle` for `brains.verify`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputBlock {
    Prose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<ProseRole>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
    },
    Code {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
        language: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        symbol: Option<String>,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        traits: Option<CodeTraits>,
    },
    Diff {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_sha: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        head_sha: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        unified_diff: String,
    },
    Spec {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        domain: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quantifier: Option<SpecQuantifier>,
        statement: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        assumptions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counterexample_or_boundary: Option<String>,
    },
    Record {
        reference: String,
        record_kind: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f64>,
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence_refs: Vec<String>,
    },
    CommandOutput {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_excerpt: Option<String>,
    },
    Table {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema_note: Option<String>,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    },
    /// Native structured JSON object or array of JSON objects (`input_json` on
    /// OpenAI Decisions API; rendered as JSON evidence on other providers).
    Json {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        data: Value,
    },
    Image {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        mime_type: String,
        source: MediaSource,
    },
    #[serde(alias = "pdf")]
    Document {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        mime_type: String,
        source: MediaSource,
    },
}

impl InputBlock {
    pub fn validate(&self, idx: usize) -> Result<()> {
        match self {
            Self::Prose { text, .. } if text.trim().is_empty() => Err(DecideError::InvalidRequest(
                format!("blocks[{idx}] (prose): text must not be empty"),
            )),
            Self::Code {
                path,
                language,
                source,
                ..
            } => {
                if path.trim().is_empty() || language.trim().is_empty() || source.trim().is_empty()
                {
                    return Err(DecideError::InvalidRequest(format!(
                        "blocks[{idx}] (code): path, language, and source must be non-empty"
                    )));
                }
                Ok(())
            }
            Self::Diff {
                path, unified_diff, ..
            } => {
                if path.trim().is_empty() || unified_diff.trim().is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "blocks[{idx}] (diff): path and unified_diff must be non-empty"
                    )));
                }
                Ok(())
            }
            Self::Spec { statement, .. } if statement.trim().is_empty() => Err(
                DecideError::InvalidRequest(format!(
                    "blocks[{idx}] (spec): statement must not be empty"
                )),
            ),
            Self::Record {
                reference,
                record_kind,
                title,
                confidence,
                body,
                ..
            } => {
                if reference.trim().is_empty()
                    || record_kind.trim().is_empty()
                    || title.trim().is_empty()
                    || body.trim().is_empty()
                {
                    return Err(DecideError::InvalidRequest(format!(
                        "blocks[{idx}] (record): reference, record_kind, title, and body must be non-empty"
                    )));
                }
                if let Some(c) = confidence {
                    if !c.is_finite() || !(0.0..=1.0).contains(c) {
                        return Err(DecideError::InvalidRequest(format!(
                            "blocks[{idx}] (record): confidence must be finite in [0.0, 1.0], got {c}"
                        )));
                    }
                }
                Ok(())
            }
            Self::CommandOutput {
                command, summary, ..
            } => {
                if command.trim().is_empty() || summary.trim().is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "blocks[{idx}] (command_output): command and summary must be non-empty"
                    )));
                }
                Ok(())
            }
            Self::Table {
                name,
                columns,
                rows,
                ..
            } => {
                if name.trim().is_empty() || columns.is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "blocks[{idx}] (table): name and columns must be non-empty"
                    )));
                }
                for (c_idx, col) in columns.iter().enumerate() {
                    if col.trim().is_empty() {
                        return Err(DecideError::InvalidRequest(format!(
                            "blocks[{idx}] (table): columns[{c_idx}] must not be blank"
                        )));
                    }
                }
                for (r_idx, row) in rows.iter().enumerate() {
                    if row.len() != columns.len() {
                        return Err(DecideError::InvalidRequest(format!(
                            "blocks[{idx}] (table): row {r_idx} has {} values, expected {} columns",
                            row.len(),
                            columns.len()
                        )));
                    }
                }
                Ok(())
            }
            Self::Json { label, data } => {
                if let Some(lbl) = label {
                    if lbl.trim().is_empty() {
                        return Err(DecideError::InvalidRequest(format!(
                            "blocks[{idx}] (json): label must not be blank when provided"
                        )));
                    }
                }
                validate_json_block_data(data).map_err(|e| match e {
                    DecideError::InvalidRequest(msg) => {
                        DecideError::InvalidRequest(format!("blocks[{idx}] (json): {msg}"))
                    }
                    other => other,
                })?;
                Ok(())
            }
            Self::Image {
                mime_type, source, ..
            } => validate_media(idx, "image", mime_type, source),
            Self::Document {
                mime_type, source, ..
            } => validate_media(idx, "document", mime_type, source),
            _ => Ok(()),
        }
    }
}

/// Validate an `input_json` payload against the OpenAI Decisions
/// `DecisionInputJSON` contract: root must be a JSON object or an array of JSON
/// objects, container nesting <= 32, total JSON values <= 10,000, compact UTF-8
/// byte length <= 256 KiB. Returns the compact byte length.
pub fn validate_json_block_data(data: &Value) -> Result<usize> {
    match data {
        Value::Object(_) => {}
        Value::Array(items) => {
            if let Some((i, _)) = items.iter().enumerate().find(|(_, v)| !v.is_object()) {
                return Err(DecideError::InvalidRequest(format!(
                    "input_json array element[{i}] must be a JSON object"
                )));
            }
        }
        _ => {
            return Err(DecideError::InvalidRequest(
                "input_json data must be a JSON object or an array of JSON objects".into(),
            ));
        }
    }
    let mut total_values = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(data, 0)];
    while let Some((val, parent_depth)) = stack.pop() {
        total_values += 1;
        if total_values > MAX_INPUT_JSON_VALUES {
            return Err(DecideError::InvalidRequest(format!(
                "input_json exceeds {MAX_INPUT_JSON_VALUES} total values"
            )));
        }
        match val {
            Value::Object(map) => {
                let d = parent_depth + 1;
                if d > MAX_INPUT_JSON_DEPTH {
                    return Err(DecideError::InvalidRequest(format!(
                        "input_json exceeds maximum container nesting depth {MAX_INPUT_JSON_DEPTH}"
                    )));
                }
                for v in map.values() {
                    stack.push((v, d));
                }
            }
            Value::Array(items) => {
                let d = parent_depth + 1;
                if d > MAX_INPUT_JSON_DEPTH {
                    return Err(DecideError::InvalidRequest(format!(
                        "input_json exceeds maximum container nesting depth {MAX_INPUT_JSON_DEPTH}"
                    )));
                }
                for v in items {
                    stack.push((v, d));
                }
            }
            _ => {}
        }
    }
    let compact_bytes = serde_json::to_vec(data)
        .map_err(|e| DecideError::InvalidRequest(format!("invalid input_json serialization: {e}")))?
        .len();
    if compact_bytes > MAX_INPUT_JSON_BYTES {
        return Err(DecideError::InvalidRequest(format!(
            "input_json compact UTF-8 size ({compact_bytes} bytes) exceeds {MAX_INPUT_JSON_BYTES} bytes"
        )));
    }
    Ok(compact_bytes)
}

fn validate_media(idx: usize, kind: &str, mime_type: &str, source: &MediaSource) -> Result<()> {
    if mime_type != mime_type.trim() || mime_type.is_empty() {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] ({kind}): mime_type must not be empty or have surrounding whitespace"
        )));
    }
    if kind == "image" {
        let valid_img = mime_type.strip_prefix("image/").is_some_and(is_rfc6838_token);
        if !valid_img {
            return Err(DecideError::InvalidRequest(format!(
                "blocks[{idx}] (image): expected image/<subtype> mime_type, got {mime_type:?}"
            )));
        }
    } else if !ALLOWED_DOCUMENT_MIMES.contains(&mime_type) {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] (document): unsupported document mime_type {mime_type:?}"
        )));
    }
    match source {
        MediaSource::Base64 { data } => {
            if data.trim().is_empty() {
                return Err(DecideError::InvalidRequest(format!(
                    "blocks[{idx}] ({kind}): base64 data must not be empty"
                )));
            }
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .map_err(|e| {
                    DecideError::InvalidRequest(format!(
                        "blocks[{idx}] ({kind}): invalid base64 data: {e}"
                    ))
                })?;
        }
        MediaSource::Uri { uri } => {
            validate_media_uri(idx, kind, uri)?;
        }
    }
    Ok(())
}

fn is_rfc6838_token(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '!' | '#' | '$' | '&' | '^' | '_' | '.' | '+' | '-')
        })
}

fn validate_media_uri(idx: usize, kind: &str, uri: &str) -> Result<()> {
    if uri.is_empty()
        || uri != uri.trim()
        || uri.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] ({kind}): uri must not be empty or contain whitespace/control chars"
        )));
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] ({kind}): uri must use https://, http://, or gs://"
        )));
    };
    if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] ({kind}): {scheme}:// uri requires a non-empty authority"
        )));
    }
    let parsed = reqwest::Url::parse(uri).map_err(|e| {
        DecideError::InvalidRequest(format!("blocks[{idx}] ({kind}): invalid uri: {e}"))
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(DecideError::InvalidRequest(format!(
            "blocks[{idx}] ({kind}): uri must not embed userinfo credentials"
        )));
    }
    match parsed.scheme() {
        "http" | "https" => {
            if parsed.host_str().is_none_or(str::is_empty) {
                return Err(DecideError::InvalidRequest(format!(
                    "blocks[{idx}] ({kind}): {}:// uri requires a non-empty host",
                    parsed.scheme()
                )));
            }
        }
        "gs" => {
            if parsed.host_str().is_none_or(str::is_empty)
                || parsed.query().is_some()
                || parsed.fragment().is_some()
                || parsed.path().trim_matches('/').is_empty()
            {
                return Err(DecideError::InvalidRequest(format!(
                    "blocks[{idx}] ({kind}): gs:// uri requires bucket and object path with no query/fragment"
                )));
            }
        }
        other => {
            return Err(DecideError::InvalidRequest(format!(
                "blocks[{idx}] ({kind}): unsupported uri scheme {other:?} (expected https, http, or gs)"
            )));
        }
    }
    Ok(())
}

/// Canonical closed-set question types supported across every `DecisionProvider`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DecisionQuestion {
    /// Yes/No predicate (`noul` in Gemini Decisions API) -> calibrated P(true) in `[0, 1]`.
    #[serde(alias = "noul")]
    Boolean {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        true_description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        false_description: Option<String>,
    },
    /// Mutually exclusive single-select choice over `2..=255` options.
    Choice {
        instructions: String,
        /// Option key -> rubric criteria description (empty string allowed).
        options: BTreeMap<String, String>,
    },
    /// Ordered discrete rubric scale over `2..=255` levels (0-based `0..levels.len()`).
    #[serde(alias = "score")]
    Rubric {
        instructions: String,
        levels: Vec<String>,
    },
}

fn valid_identifier(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && !id.chars().any(|c| c.is_control())
}

impl DecisionQuestion {
    pub fn validate(&self, qid: &str) -> Result<()> {
        if !valid_identifier(qid) {
            return Err(DecideError::InvalidRequest(format!(
                "question id {qid:?} must be non-empty without control chars or leading/trailing whitespace"
            )));
        }
        match self {
            Self::Boolean { instructions, .. } => {
                if instructions.trim().is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "question {qid:?}: instructions must not be empty"
                    )));
                }
            }
            Self::Choice {
                instructions,
                options,
            } => {
                if instructions.trim().is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "question {qid:?}: instructions must not be empty"
                    )));
                }
                if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&options.len()) {
                    return Err(DecideError::InvalidRequest(format!(
                        "question {qid:?} (choice): expected {MIN_OPTIONS}..={MAX_OPTIONS} options, got {}",
                        options.len()
                    )));
                }
                for key in options.keys() {
                    if !valid_identifier(key) {
                        return Err(DecideError::InvalidRequest(format!(
                            "question {qid:?} (choice): invalid option key {key:?} (no leading/trailing whitespace or control chars)"
                        )));
                    }
                }
            }
            Self::Rubric {
                instructions,
                levels,
            } => {
                if instructions.trim().is_empty() {
                    return Err(DecideError::InvalidRequest(format!(
                        "question {qid:?}: instructions must not be empty"
                    )));
                }
                if !(MIN_OPTIONS..=MAX_OPTIONS).contains(&levels.len()) {
                    return Err(DecideError::InvalidRequest(format!(
                        "question {qid:?} (rubric): expected {MIN_OPTIONS}..={MAX_OPTIONS} levels, got {}",
                        levels.len()
                    )));
                }
                for (i, lvl) in levels.iter().enumerate() {
                    if lvl.trim().is_empty() {
                        return Err(DecideError::InvalidRequest(format!(
                            "question {qid:?} (rubric): levels[{i}] must not be empty"
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequest {
    /// Typed input blocks forming the shared context evaluated once across all questions.
    pub blocks: Vec<InputBlock>,
    /// Questions keyed by unique caller-chosen IDs (`1..=1000`).
    pub questions: BTreeMap<String, DecisionQuestion>,
    /// Optional serialization format override for structured blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_format: Option<RenderFormat>,
}

impl DecisionRequest {
    pub fn validate(&self) -> Result<()> {
        if self.blocks.is_empty() {
            return Err(DecideError::InvalidRequest(
                "blocks must contain at least one InputBlock".into(),
            ));
        }
        if self.questions.is_empty() || self.questions.len() > MAX_QUESTIONS_PER_BATCH {
            return Err(DecideError::InvalidRequest(format!(
                "questions must contain 1..={MAX_QUESTIONS_PER_BATCH} entries, got {}",
                self.questions.len()
            )));
        }
        for (i, block) in self.blocks.iter().enumerate() {
            block.validate(i)?;
        }
        for (qid, q) in &self.questions {
            q.validate(qid)?;
        }
        Ok(())
    }

    /// Deterministic SHA-256 hex digest of the canonical input blocks.
    pub fn input_digest(&self) -> String {
        let bytes = serde_json::to_vec(&self.blocks).unwrap_or_default();
        let mut h = Sha256::new();
        h.update(&bytes);
        format!("{:x}", h.finalize())
    }

    /// Deterministic SHA-256 hex digest covering blocks, questions, and effective render format.
    pub fn request_digest(&self) -> String {
        let payload = serde_json::json!({
            "blocks": self.blocks,
            "questions": self.questions,
            "render_format": self.render_format.unwrap_or_default(),
        });
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        let mut h = Sha256::new();
        h.update(&bytes);
        format!("{:x}", h.finalize())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationKind {
    /// Direct single-pass closed-set probabilities (e.g. `gemini-decision-2`).
    NativeDecisionApi,
    /// OpenAI-compatible chat completion whose structured JSON confidence is
    /// capped by the probability of the tokens spelling each deciding number.
    OpenAiLogprobs,
    /// OpenAI-compatible chat completion with structured JSON probabilities.
    OpenAiStructuredJson,
    /// Deterministic offline fixture/rule provider.
    DeterministicFixture,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionAnswer {
    Boolean {
        /// Calibrated `P(true)` in `[0.0, 1.0]`.
        probability: f64,
        /// `probability >= 0.5`.
        answer: bool,
        /// Closed-world confidence in `[0.0, 1.0]`.
        confidence: f64,
    },
    Choice {
        /// Winning option key.
        selected: String,
        /// Normalized probability distribution across option keys.
        probabilities: BTreeMap<String, f64>,
        /// Closed-world confidence in `[0.0, 1.0]`.
        confidence: f64,
    },
    Rubric {
        /// Probability-weighted expected score `sum_k k * p_k` in `[0, levels.len() - 1]`.
        expected_score: f64,
        /// Normalized expected score in `[0.0, 1.0]` (`expected_score / (levels.len() - 1)`).
        normalized_score: f64,
        /// Highest-probability discrete level index (`0..levels.len()`).
        top_level: usize,
        /// Per-level probability distribution keyed by `"0"`, `"1"`, ...
        probabilities: BTreeMap<String, f64>,
        /// Level index -> rubric description.
        legend: BTreeMap<String, String>,
        /// Closed-world confidence in `[0.0, 1.0]`.
        confidence: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct DecisionUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DecisionResponse {
    pub provider: String,
    pub model: String,
    pub calibration: CalibrationKind,
    pub render_format: RenderFormat,
    pub input_digest: String,
    pub answers: BTreeMap<String, DecisionAnswer>,
    pub usage: DecisionUsage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderCapabilities {
    pub max_questions: usize,
    pub supports_images: bool,
    pub supports_documents: bool,
    pub zero_output_tokens: bool,
}
