//! Write-time fragmentation (PLAN 2.8, docs/research/fragmentation.md):
//! recursive structure-aware splitting — headings → paragraphs → sentences —
//! targeting ~200–300 tokens with ZERO overlap, each chunk carrying its
//! index and heading breadcrumb (§3.2). Code splits at item boundaries.
//! Everything sits behind [`chunk`] so the M2 eval can overturn any of it.

use serde::{Deserialize, Serialize};

/// Default target per the research findings (~200–300 tokens; zero overlap).
pub const DEFAULT_MAX_TOKENS: usize = 300;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub index: usize,
    /// Heading path this chunk fell under, e.g. `"4 Evaluation › 4.2 Long-context"`.
    pub breadcrumb: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    Markdown,
    Code,
}

/// Cheap token estimate (~4 chars/token). The eval measures retrieval
/// quality, not tokenizer fidelity — this only has to be consistent.
pub fn est_tokens(s: &str) -> usize {
    s.chars().count().div_ceil(4)
}

pub fn chunk(content: &str, ctype: ContentType, max_tokens: usize) -> Vec<Chunk> {
    let raw = match ctype {
        ContentType::Markdown => chunk_markdown(content, max_tokens),
        ContentType::Code => chunk_code(content, max_tokens),
    };
    raw.into_iter()
        .enumerate()
        .map(|(index, (breadcrumb, text))| Chunk {
            index,
            breadcrumb,
            text,
        })
        .collect()
}

/// Markdown: walk the heading tree keeping a breadcrumb; greedily pack
/// paragraphs under each heading into chunks up to `max_tokens`; split
/// oversized paragraphs at sentence boundaries. No overlap.
fn chunk_markdown(content: &str, max_tokens: usize) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // breadcrumb stack: (level, title)
    let mut crumbs: Vec<(usize, String)> = Vec::new();
    let mut current = String::new();

    let flush = |out: &mut Vec<(String, String)>, crumbs: &[(usize, String)], buf: &mut String| {
        let text = buf.trim().to_string();
        if !text.is_empty() {
            let breadcrumb = crumbs
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(" › ");
            out.push((breadcrumb, text));
        }
        buf.clear();
    };

    let mut in_fence = false;
    for block in split_blocks(content) {
        let first = block.lines().next().unwrap_or("");
        let fence_toggles = block
            .lines()
            .filter(|l| l.trim_start().starts_with("```"))
            .count();
        let heading_level = if !in_fence && first.starts_with('#') {
            Some(first.chars().take_while(|&c| c == '#').count())
        } else {
            None
        };

        if let Some(level) = heading_level {
            // New heading: close the running chunk, adjust the breadcrumb.
            flush(&mut out, &crumbs, &mut current);
            let title = first.trim_start_matches('#').trim().to_string();
            crumbs.retain(|(l, _)| *l < level);
            crumbs.push((level, title));
            // Heading body (rest of block, if any) continues below.
            let rest: String = block.lines().skip(1).collect::<Vec<_>>().join("\n");
            if !rest.trim().is_empty() {
                current.push_str(rest.trim());
                current.push_str("\n\n");
            }
        } else {
            // Would this block overflow the chunk?
            if est_tokens(&current) + est_tokens(&block) > max_tokens && !current.is_empty() {
                flush(&mut out, &crumbs, &mut current);
            }
            if est_tokens(&block) > max_tokens && fence_toggles == 0 {
                // Oversized paragraph: sentence-split, still zero overlap.
                let breadcrumb = crumbs
                    .iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join(" › ");
                for piece in split_sentences_packed(&block, max_tokens) {
                    out.push((breadcrumb.clone(), piece));
                }
            } else {
                current.push_str(block.trim_end());
                current.push_str("\n\n");
            }
        }
        if fence_toggles % 2 == 1 {
            in_fence = !in_fence;
        }
    }
    flush(&mut out, &crumbs, &mut current);
    out
}

/// Blank-line-separated blocks, keeping fenced code blocks intact.
fn split_blocks(content: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut buf = String::new();
    let mut in_fence = false;
    for line in content.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if line.trim().is_empty() && !in_fence {
            if !buf.trim().is_empty() {
                blocks.push(std::mem::take(&mut buf));
            }
            buf.clear();
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if !buf.trim().is_empty() {
        blocks.push(buf);
    }
    blocks
}

/// Pack sentences into ≤ max_tokens pieces (no overlap).
fn split_sentences_packed(text: &str, max_tokens: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut buf = String::new();
    for sentence in split_sentences(text) {
        if est_tokens(&buf) + est_tokens(&sentence) > max_tokens && !buf.is_empty() {
            pieces.push(buf.trim().to_string());
            buf.clear();
        }
        buf.push_str(&sentence);
        buf.push(' ');
    }
    if !buf.trim().is_empty() {
        pieces.push(buf.trim().to_string());
    }
    pieces
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for c in text.chars() {
        buf.push(c);
        if matches!(c, '.' | '!' | '?') {
            out.push(std::mem::take(&mut buf));
        }
    }
    if !buf.trim().is_empty() {
        out.push(buf);
    }
    out
}

/// Code: split at top-level item boundaries (fn/impl/struct/enum/mod/trait…),
/// packing small items together up to `max_tokens`. Breadcrumb = first item
/// signature in the chunk.
fn chunk_code(content: &str, max_tokens: usize) -> Vec<(String, String)> {
    const ITEM_STARTS: [&str; 10] = [
        "fn ",
        "pub fn ",
        "impl ",
        "struct ",
        "pub struct ",
        "enum ",
        "pub enum ",
        "trait ",
        "pub trait ",
        "mod ",
    ];
    let mut items: Vec<String> = Vec::new();
    let mut buf = String::new();
    for line in content.lines() {
        let is_item_start = !line.starts_with(char::is_whitespace)
            && ITEM_STARTS.iter().any(|p| line.starts_with(p));
        if is_item_start && !buf.trim().is_empty() {
            items.push(std::mem::take(&mut buf));
        }
        buf.push_str(line);
        buf.push('\n');
    }
    if !buf.trim().is_empty() {
        items.push(buf);
    }

    let mut out: Vec<(String, String)> = Vec::new();
    let mut chunk = String::new();
    let mut crumb: Option<String> = None;
    let sig = |s: &str| s.lines().next().unwrap_or("").trim().to_string();
    let is_item = |s: &str| ITEM_STARTS.iter().any(|p| s.trim_start().starts_with(p));
    for item in items {
        if est_tokens(&chunk) + est_tokens(&item) > max_tokens && !chunk.is_empty() {
            out.push((crumb.take().unwrap_or_default(), chunk.trim().to_string()));
            chunk.clear();
        }
        // Breadcrumb = first *item* signature in the chunk; preamble
        // (use/mod-level statements) only wins when nothing else does.
        if crumb.is_none() || (is_item(&item) && !is_item(crumb.as_deref().unwrap_or(""))) {
            crumb = Some(sig(&item));
        }
        chunk.push_str(&item);
    }
    if !chunk.trim().is_empty() {
        out.push((crumb.unwrap_or_default(), chunk.trim().to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_breadcrumbs_follow_heading_tree() {
        let doc = "# Paper\n\nIntro text.\n\n## 4 Evaluation\n\nSetup details.\n\n### 4.2 Long-context\n\nThe finding lives here.\n\n## 5 Conclusion\n\nWrap up.\n";
        let chunks = chunk(doc, ContentType::Markdown, 300);
        let crumb_of = |needle: &str| {
            chunks
                .iter()
                .find(|c| c.text.contains(needle))
                .map(|c| c.breadcrumb.clone())
                .unwrap()
        };
        assert_eq!(crumb_of("Intro text"), "Paper");
        assert_eq!(
            crumb_of("finding lives"),
            "Paper › 4 Evaluation › 4.2 Long-context"
        );
        assert_eq!(crumb_of("Wrap up"), "Paper › 5 Conclusion");
        // Indices are sequential.
        for (i, c) in chunks.iter().enumerate() {
            assert_eq!(c.index, i);
        }
    }

    #[test]
    fn packs_to_target_with_zero_overlap() {
        let para = "This is a sentence about channels. ".repeat(120); // ~1000 tokens
        let doc = format!("# T\n\n{para}");
        let chunks = chunk(&doc, ContentType::Markdown, 300);
        assert!(
            chunks.len() >= 3,
            "oversized paragraph must split: {}",
            chunks.len()
        );
        for c in &chunks {
            assert!(
                est_tokens(&c.text) <= 330,
                "chunk near target: {}",
                est_tokens(&c.text)
            );
        }
        // Zero overlap: total content ≈ original (whitespace aside).
        let total: usize = chunks
            .iter()
            .map(|c| c.text.split_whitespace().count())
            .sum();
        let orig = doc.split_whitespace().count();
        assert!(
            total <= orig + chunks.len(),
            "no duplicated sentences: {total} vs {orig}"
        );
    }

    #[test]
    fn code_splits_at_item_boundaries() {
        let code = "use std::fmt;\n\npub fn alpha() {\n    body();\n}\n\nfn beta() {\n    body();\n}\n\npub struct Gamma {\n    field: u32,\n}\n";
        let chunks = chunk(code, ContentType::Code, 20);
        assert!(chunks.len() >= 2);
        assert!(chunks.iter().any(|c| c.breadcrumb.contains("pub fn alpha")));
        // Every fn/struct present exactly once across chunks.
        let joined: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(joined.matches("fn alpha").count(), 1);
        assert_eq!(joined.matches("struct Gamma").count(), 1);
    }

    #[test]
    fn fenced_code_blocks_stay_intact() {
        let doc = "# T\n\nBefore.\n\n```rust\nfn x() {}\n\nfn y() {}\n```\n\nAfter.\n";
        let chunks = chunk(doc, ContentType::Markdown, 300);
        let with_fence: Vec<_> = chunks.iter().filter(|c| c.text.contains("```")).collect();
        assert_eq!(with_fence.len(), 1, "fence must not split: {chunks:#?}");
        assert!(with_fence[0].text.contains("fn x") && with_fence[0].text.contains("fn y"));
    }
}
