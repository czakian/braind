//! Deterministic, boundary-escaped rendering of typed [`InputBlock`]s into
//! multimodal parts plus conservative preflight token estimation for
//! [`crate::budget::BudgetGuard`].

use serde_json::Value;

use crate::types::{CodeTraits, InputBlock, MediaSource, RenderFormat};

/// Conservative per-image / per-document reservation charges used during preflight.
pub const ESTIMATED_IMAGE_TOKENS: u64 = 2048;
pub const ESTIMATED_DOCUMENT_TOKENS: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderedPart {
    Text(String),
    Image {
        mime_type: String,
        source: MediaSource,
    },
    Document {
        mime_type: String,
        source: MediaSource,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum OpenAiRenderedPart {
    Text(String),
    Json(Value),
    Image {
        mime_type: String,
        source: MediaSource,
    },
    Document {
        mime_type: String,
        source: MediaSource,
    },
}

/// Render `blocks` for OpenAI Decisions API (`/v1/decisions`), preserving
/// structured JSON natively as `input_json` parts (`InputBlock::Json` under
/// both formats, and structured blocks as `input_json` objects / arrays of
/// objects under `RenderFormat::CanonicalJson`).
pub fn render_blocks_openai(blocks: &[InputBlock], format: RenderFormat) -> Vec<OpenAiRenderedPart> {
    let mut parts: Vec<OpenAiRenderedPart> = Vec::new();
    let mut text_buf = String::new();
    let mut json_buf: Vec<Value> = Vec::new();

    let flush_pending = |text_buf: &mut String,
                         json_buf: &mut Vec<Value>,
                         out: &mut Vec<OpenAiRenderedPart>| {
        if !text_buf.is_empty() {
            out.push(OpenAiRenderedPart::Text(std::mem::take(text_buf)));
        }
        if !json_buf.is_empty() {
            let val = if json_buf.len() == 1 {
                json_buf.pop().expect("len 1")
            } else {
                Value::Array(std::mem::take(json_buf))
            };
            out.push(OpenAiRenderedPart::Json(val));
        }
    };

    for (idx, block) in blocks.iter().enumerate() {
        let num = idx + 1;
        match block {
            InputBlock::Image {
                label,
                mime_type,
                source,
            } => {
                if let Some(lbl) = label {
                    match format {
                        RenderFormat::StructuredXml => {
                            let cap = render_caption(num, "image", lbl, format);
                            push_segment(&mut text_buf, &cap);
                        }
                        RenderFormat::CanonicalJson => {
                            json_buf.push(serde_json::json!({
                                "block_index": num,
                                "media_caption": { "kind": "image", "label": lbl },
                            }));
                        }
                    }
                }
                flush_pending(&mut text_buf, &mut json_buf, &mut parts);
                parts.push(OpenAiRenderedPart::Image {
                    mime_type: mime_type.clone(),
                    source: source.clone(),
                });
            }
            InputBlock::Document {
                label,
                mime_type,
                source,
            } => {
                if let Some(lbl) = label {
                    match format {
                        RenderFormat::StructuredXml => {
                            let cap = render_caption(num, "document", lbl, format);
                            push_segment(&mut text_buf, &cap);
                        }
                        RenderFormat::CanonicalJson => {
                            json_buf.push(serde_json::json!({
                                "block_index": num,
                                "media_caption": { "kind": "document", "label": lbl },
                            }));
                        }
                    }
                }
                flush_pending(&mut text_buf, &mut json_buf, &mut parts);
                parts.push(OpenAiRenderedPart::Document {
                    mime_type: mime_type.clone(),
                    source: source.clone(),
                });
            }
            InputBlock::Json { label, data } => {
                if let Some(lbl) = label {
                    match format {
                        RenderFormat::StructuredXml => {
                            let cap = render_caption(num, "json", lbl, format);
                            push_segment(&mut text_buf, &cap);
                        }
                        RenderFormat::CanonicalJson => {
                            json_buf.push(serde_json::json!({
                                "block_index": num,
                                "media_caption": { "kind": "json", "label": lbl },
                            }));
                        }
                    }
                }
                flush_pending(&mut text_buf, &mut json_buf, &mut parts);
                parts.push(OpenAiRenderedPart::Json(data.clone()));
            }
            other => match format {
                RenderFormat::StructuredXml => {
                    let seg = render_block_xml(num, other);
                    push_segment(&mut text_buf, &seg);
                }
                RenderFormat::CanonicalJson => {
                    json_buf.push(serde_json::json!({
                        "block_index": num,
                        "datum": other,
                    }));
                }
            },
        }
    }
    flush_pending(&mut text_buf, &mut json_buf, &mut parts);
    parts
}

/// Conservative preflight token estimate for OpenAI rendered parts, counting
/// compact UTF-8 bytes of native `input_json` payloads.
pub fn estimate_openai_request_tokens(
    parts: &[OpenAiRenderedPart],
    question_bytes: usize,
    max_output_tokens: u64,
) -> u64 {
    let mut text_bytes = question_bytes as u64;
    let mut media_tokens: u64 = 0;
    for part in parts {
        match part {
            OpenAiRenderedPart::Text(t) => {
                text_bytes = text_bytes.saturating_add(t.len() as u64);
            }
            OpenAiRenderedPart::Json(v) => {
                let len = serde_json::to_vec(v).map(|b| b.len() as u64).unwrap_or(0);
                text_bytes = text_bytes.saturating_add(len);
            }
            OpenAiRenderedPart::Image { .. } => {
                media_tokens = media_tokens.saturating_add(ESTIMATED_IMAGE_TOKENS);
            }
            OpenAiRenderedPart::Document { .. } => {
                media_tokens = media_tokens.saturating_add(ESTIMATED_DOCUMENT_TOKENS);
            }
        }
    }
    text_bytes
        .div_ceil(2)
        .saturating_add(media_tokens)
        .saturating_add(max_output_tokens)
        .saturating_add(64)
}

/// Render `blocks` under `format`. Adjacent text blocks are joined with
/// double newlines so providers see a clean text segment between multimodal
/// parts while keeping exact block ordering and format-consistent captions.
pub fn render_blocks(blocks: &[InputBlock], format: RenderFormat) -> Vec<RenderedPart> {
    let mut parts: Vec<RenderedPart> = Vec::new();
    let mut text_buf = String::new();

    let flush_text = |buf: &mut String, out: &mut Vec<RenderedPart>| {
        if !buf.is_empty() {
            out.push(RenderedPart::Text(std::mem::take(buf)));
        }
    };

    for (idx, block) in blocks.iter().enumerate() {
        let num = idx + 1;
        match block {
            InputBlock::Image {
                label,
                mime_type,
                source,
            } => {
                if let Some(lbl) = label {
                    let cap = render_caption(num, "image", lbl, format);
                    push_segment(&mut text_buf, &cap);
                }
                flush_text(&mut text_buf, &mut parts);
                parts.push(RenderedPart::Image {
                    mime_type: mime_type.clone(),
                    source: source.clone(),
                });
            }
            InputBlock::Document {
                label,
                mime_type,
                source,
            } => {
                if let Some(lbl) = label {
                    let cap = render_caption(num, "document", lbl, format);
                    push_segment(&mut text_buf, &cap);
                }
                flush_text(&mut text_buf, &mut parts);
                parts.push(RenderedPart::Document {
                    mime_type: mime_type.clone(),
                    source: source.clone(),
                });
            }
            other => {
                let seg = match format {
                    RenderFormat::StructuredXml => render_block_xml(num, other),
                    RenderFormat::CanonicalJson => render_block_json(num, other),
                };
                push_segment(&mut text_buf, &seg);
            }
        }
    }
    flush_text(&mut text_buf, &mut parts);
    parts
}

fn render_caption(num: usize, kind: &str, label: &str, format: RenderFormat) -> String {
    match format {
        RenderFormat::StructuredXml => format!(
            "<media_caption index=\"{num}\" kind=\"{kind}\">{}</media_caption>",
            xml_text(label)
        ),
        RenderFormat::CanonicalJson => serde_json::to_string_pretty(&serde_json::json!({
            "block_index": num,
            "media_caption": {
                "kind": kind,
                "label": label,
            }
        }))
        .unwrap_or_default(),
    }
}

fn push_segment(buf: &mut String, seg: &str) {
    if !buf.is_empty() {
        buf.push_str("\n\n");
    }
    buf.push_str(seg);
}

fn strip_illegal_xml_chars(val: &str) -> String {
    val.chars()
        .filter(|&c| matches!(c, '\t' | '\n' | '\r') || (!c.is_control() && c != '\u{FFFE}' && c != '\u{FFFF}'))
        .collect()
}

/// Escape XML attribute values (including quotes and angle brackets).
fn xml_attr(val: &str) -> String {
    strip_illegal_xml_chars(val)
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Escape XML text content so literal closing tags inside evidence cannot break
/// the surrounding `<evidence_block>` delimiter.
fn xml_text(val: &str) -> String {
    strip_illegal_xml_chars(val)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Choose a backtick fence strictly longer than any backtick run in `body`.
fn safe_fence(body: &str) -> String {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for ch in body.chars() {
        if ch == '`' {
            cur += 1;
            if cur > max_run {
                max_run = cur;
            }
        } else {
            cur = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}

fn render_traits_attrs(traits: &CodeTraits) -> String {
    let mut out = String::new();
    for (k, v) in [
        ("pure", traits.pure),
        ("uses_unsafe", traits.uses_unsafe),
        ("uses_async", traits.uses_async),
        ("uses_floats", traits.uses_floats),
        ("external_io", traits.external_io),
    ] {
        if let Some(b) = v {
            out.push_str(&format!(" {k}=\"{b}\""));
        }
    }
    out
}

fn render_block_xml(num: usize, block: &InputBlock) -> String {
    match block {
        InputBlock::Prose { role, title, text } => {
            let mut attrs = format!("index=\"{num}\" kind=\"prose\"");
            if let Some(r) = role {
                attrs.push_str(&format!(" role=\"{}\"", r.as_str()));
            }
            if let Some(t) = title {
                attrs.push_str(&format!(" title=\"{}\"", xml_attr(t)));
            }
            format!("<evidence_block {attrs}>\n{}\n</evidence_block>", xml_text(text))
        }
        InputBlock::Code {
            path,
            sha256,
            language,
            symbol,
            source,
            traits,
        } => {
            let mut attrs = format!(
                "index=\"{num}\" kind=\"code\" path=\"{}\" language=\"{}\"",
                xml_attr(path),
                xml_attr(language)
            );
            if let Some(sha) = sha256 {
                attrs.push_str(&format!(" sha256=\"{}\"", xml_attr(sha)));
            }
            if let Some(sym) = symbol {
                attrs.push_str(&format!(" symbol=\"{}\"", xml_attr(sym)));
            }
            if let Some(t) = traits {
                attrs.push_str(&render_traits_attrs(t));
            }
            let escaped_src = xml_text(source);
            let fence = safe_fence(&escaped_src);
            let safe_lang: String = language
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '#'))
                .collect();
            format!(
                "<evidence_block {attrs}>\n{fence}{safe_lang}\n{escaped_src}\n{fence}\n</evidence_block>"
            )
        }
        InputBlock::Diff {
            path,
            base_sha,
            head_sha,
            summary,
            unified_diff,
        } => {
            let mut attrs = format!("index=\"{num}\" kind=\"diff\" path=\"{}\"", xml_attr(path));
            if let Some(b) = base_sha {
                attrs.push_str(&format!(" base_sha=\"{}\"", xml_attr(b)));
            }
            if let Some(h) = head_sha {
                attrs.push_str(&format!(" head_sha=\"{}\"", xml_attr(h)));
            }
            let escaped_diff = xml_text(unified_diff);
            let fence = safe_fence(&escaped_diff);
            let mut body = String::new();
            if let Some(s) = summary {
                body.push_str(&format!("Summary: {}\n", xml_text(s)));
            }
            body.push_str(&format!("{fence}diff\n{escaped_diff}\n{fence}"));
            format!("<evidence_block {attrs}>\n{body}\n</evidence_block>")
        }
        InputBlock::Spec {
            id,
            domain,
            quantifier,
            statement,
            assumptions,
            counterexample_or_boundary,
        } => {
            let mut attrs = format!("index=\"{num}\" kind=\"spec\"");
            if let Some(i) = id {
                attrs.push_str(&format!(" id=\"{}\"", xml_attr(i)));
            }
            if let Some(d) = domain {
                attrs.push_str(&format!(" domain=\"{}\"", xml_attr(d)));
            }
            if let Some(q) = quantifier {
                attrs.push_str(&format!(" quantifier=\"{}\"", q.as_str()));
            }
            let mut lines = vec![format!("Statement: {}", xml_text(statement))];
            if !assumptions.is_empty() {
                lines.push("Assumptions:".into());
                for a in assumptions {
                    lines.push(format!("- {}", xml_text(a)));
                }
            }
            if let Some(ce) = counterexample_or_boundary {
                lines.push(format!("Counterexample / Boundary: {}", xml_text(ce)));
            }
            format!(
                "<evidence_block {attrs}>\n{}\n</evidence_block>",
                lines.join("\n")
            )
        }
        InputBlock::Record {
            reference,
            record_kind,
            title,
            confidence,
            body,
            evidence_refs,
        } => {
            let mut attrs = format!(
                "index=\"{num}\" kind=\"record\" ref=\"{}\" record_kind=\"{}\" title=\"{}\"",
                xml_attr(reference),
                xml_attr(record_kind),
                xml_attr(title)
            );
            if let Some(c) = confidence {
                attrs.push_str(&format!(" confidence=\"{c:.3}\""));
            }
            let mut content = xml_text(body);
            if !evidence_refs.is_empty() {
                let escaped_refs: Vec<String> = evidence_refs.iter().map(|r| xml_text(r)).collect();
                content.push_str(&format!("\nEvidence refs: {}", escaped_refs.join(", ")));
            }
            format!("<evidence_block {attrs}>\n{content}\n</evidence_block>")
        }
        InputBlock::CommandOutput {
            command,
            exit_code,
            summary,
            output_excerpt,
        } => {
            let mut attrs = format!(
                "index=\"{num}\" kind=\"command_output\" command=\"{}\"",
                xml_attr(command)
            );
            if let Some(code) = exit_code {
                attrs.push_str(&format!(" exit_code=\"{code}\""));
            }
            let mut content = format!("Outcome: {}", xml_text(summary));
            if let Some(out) = output_excerpt {
                let escaped_out = xml_text(out);
                let fence = safe_fence(&escaped_out);
                content.push_str(&format!("\n{fence}text\n{escaped_out}\n{fence}"));
            }
            format!("<evidence_block {attrs}>\n{content}\n</evidence_block>")
        }
        InputBlock::Table {
            name,
            schema_note,
            columns,
            rows,
        } => {
            let attrs = format!("index=\"{num}\" kind=\"table\" name=\"{}\"", xml_attr(name));
            let mut lines = Vec::new();
            if let Some(note) = schema_note {
                lines.push(format!("Schema: {}", xml_text(note)));
            }
            let escaped_cols: Vec<String> = columns.iter().map(|c| xml_text(c).replace('|', "\\|")).collect();
            lines.push(format!("| {} |", escaped_cols.join(" | ")));
            lines.push(format!(
                "| {} |",
                columns.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")
            ));
            for row in rows {
                let cells: Vec<String> = row.iter().map(format_cell).collect();
                lines.push(format!("| {} |", cells.join(" | ")));
            }
            format!(
                "<evidence_block {attrs}>\n{}\n</evidence_block>",
                lines.join("\n")
            )
        }
        InputBlock::Json { label, data } => {
            let mut attrs = format!("index=\"{num}\" kind=\"json\"");
            if let Some(lbl) = label {
                attrs.push_str(&format!(" label=\"{}\"", xml_attr(lbl)));
            }
            let body = xml_text(&serde_json::to_string(data).unwrap_or_default());
            let fence = safe_fence(&body);
            format!("<evidence_block {attrs}>\n{fence}json\n{body}\n{fence}\n</evidence_block>")
        }
        InputBlock::Image { .. } | InputBlock::Document { .. } => String::new(),
    }
}

fn format_cell(v: &Value) -> String {
    let raw = match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    };
    xml_text(&raw).replace('|', "\\|").replace('\n', " ")
}

fn render_block_json(num: usize, block: &InputBlock) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "block_index": num,
        "datum": block,
    }))
    .unwrap_or_default()
}

/// Conservative preflight token estimate (not a billing guarantee) covering text
/// bytes, serialized question IDs/criteria, framing overhead, media allowances,
/// and any explicit completion-token cap.
pub fn estimate_request_tokens(
    parts: &[RenderedPart],
    question_bytes: usize,
    max_output_tokens: u64,
) -> u64 {
    let mut text_bytes = question_bytes as u64;
    let mut media_tokens: u64 = 0;
    for part in parts {
        match part {
            RenderedPart::Text(t) => {
                text_bytes = text_bytes.saturating_add(t.len() as u64);
            }
            RenderedPart::Image { .. } => {
                media_tokens = media_tokens.saturating_add(ESTIMATED_IMAGE_TOKENS);
            }
            RenderedPart::Document { .. } => {
                media_tokens = media_tokens.saturating_add(ESTIMATED_DOCUMENT_TOKENS);
            }
        }
    }
    // 2 bytes/token is ~2x more conservative than typical English/code prose.
    let text_tokens = text_bytes.div_ceil(2);
    text_tokens
        .saturating_add(media_tokens)
        .saturating_add(max_output_tokens)
        .saturating_add(64)
}
