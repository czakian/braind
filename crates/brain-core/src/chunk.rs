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

/// M1 accounting mode: corrected (default) vs legacy `est_tokens`.
/// Env `BRAIND_TOKEN_ACCOUNTING=legacy` restores legacy byte-for-byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountingMode {
    #[default]
    Corrected,
    LegacyEst,
}

impl AccountingMode {
    pub fn from_env() -> Self {
        match std::env::var("BRAIND_TOKEN_ACCOUNTING").as_deref() {
            Ok("legacy") | Ok("est") | Ok("legacy_est") => Self::LegacyEst,
            _ => Self::Corrected,
        }
    }
}

/// Content classes priced by M0 tokenizer-error study (primary bge-m3
/// XLM-R, `evals/results/tokenizer-error.json`). Factors are the M0
/// worst-case ratios (real/est), so corrected counts never under-count
/// any M0 sample; residual over-count vs the M0 mean is prose +5.6%,
/// code +8.3%, JSON +5.7%, CJK +13.7%, URL +6.6% (worst sample +33%).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentClass {
    Prose,
    Code,
    Json,
    Cjk,
    Url,
}

impl ContentClass {
    fn worst_factor(self) -> f64 {
        match self {
            Self::Prose => 1.034,
            Self::Code => 1.596,
            Self::Json => 1.891,
            Self::Cjk => 2.833,
            Self::Url => 1.778,
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9FFF}' | '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{AC00}'..='\u{D7AF}')
}

fn is_cjk_priced(c: char) -> bool {
    is_cjk(c) || matches!(c, '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')
}

/// Real-token accounting seam beside `est_tokens` (M1 design (b):
/// corrected estimate, not an in-process tokenizer — loading the
/// embedder's XLM-R tokenizer per envelope would price by the wrong
/// tokenizer (M0 secondary GPT-2 CJK ratio 7.28 vs primary 2.83) and
/// add per-envelope latency; the corrected factor is O(n), zero-dep).
pub struct TokenCounter;

impl TokenCounter {
    /// Additive per-char pricing: every char adds a positive weight, so
    /// the count is monotonic under any append. CJK-priced chars weigh
    /// the CJK factor; other chars weigh the stable feature factor
    /// (JSON prefix / URL / code markers — all append-stable, never
    /// lost when text is appended).
    pub fn count(s: &str) -> usize {
        if s.is_empty() {
            return 0;
        }
        let factor = Self::feature_class(s).worst_factor();
        let sum: f64 = s
            .chars()
            .map(|c| {
                if is_cjk_priced(c) {
                    ContentClass::Cjk.worst_factor() / 4.0
                } else {
                    factor / 4.0
                }
            })
            .sum();
        (sum.ceil() as usize).max(1)
    }

    fn feature_class(s: &str) -> ContentClass {
        let t = s.trim_start();
        if t.starts_with('{') || t.starts_with('[') {
            return ContentClass::Json;
        }
        if s.contains("://") {
            return ContentClass::Url;
        }
        let markers = [
            s.contains("::"),
            s.contains("->"),
            s.contains("=>"),
            s.contains("fn "),
            s.contains("let "),
            s.contains("pub "),
            s.contains("struct "),
            s.contains("impl "),
        ]
        .iter()
        .filter(|m| **m)
        .count();
        if s.contains("::") || s.contains("->") || markers >= 2 {
            return ContentClass::Code;
        }
        ContentClass::Prose
    }

    pub fn count_as(s: &str, class: ContentClass) -> usize {
        if s.is_empty() {
            return 0;
        }
        let base = class.worst_factor();
        let sum: f64 = s
            .chars()
            .map(|c| {
                if is_cjk_priced(c) {
                    if class == ContentClass::Cjk {
                        1.0
                    } else {
                        ContentClass::Cjk.worst_factor() / 4.0
                    }
                } else {
                    base / 4.0
                }
            })
            .sum();
        (sum.ceil() as usize).max(1)
    }

    pub fn count_legacy(s: &str) -> usize {
        est_tokens(s)
    }

    pub fn count_accounted(s: &str) -> usize {
        match AccountingMode::from_env() {
            AccountingMode::LegacyEst => Self::count_legacy(s),
            AccountingMode::Corrected => Self::count(s),
        }
    }

    pub fn count_accounted_as(s: &str, class: ContentClass) -> usize {
        match AccountingMode::from_env() {
            AccountingMode::LegacyEst => Self::count_legacy(s),
            AccountingMode::Corrected => Self::count_as(s, class),
        }
    }

    pub fn classify(s: &str) -> ContentClass {
        let t = s.trim_start();
        if t.starts_with('{') || t.starts_with('[') {
            return ContentClass::Json;
        }
        let cjk = s.chars().filter(|&c| is_cjk_priced(c)).count();
        if cjk >= 3 {
            return ContentClass::Cjk;
        }
        match Self::feature_class(s) {
            ContentClass::Json => ContentClass::Json,
            ContentClass::Url => ContentClass::Url,
            ContentClass::Code => ContentClass::Code,
            _ => ContentClass::Prose,
        }
    }
}

pub fn count_tokens(s: &str) -> usize {
    TokenCounter::count(s)
}

pub fn count_tokens_accounted(s: &str) -> usize {
    TokenCounter::count_accounted(s)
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

    // M1: corrected counter vs M0 known tokenizations (primary bge-m3
    // XLM-R counts from evals/results/tokenizer-error.json). Bound
    // stated here: corrected count is in [real, 1.35*real] on every
    // M0 sample (worst-factor pricing never under-counts), and for
    // JSON/CJK it is at least est * (p95 factor 1.891 / 2.833).
    #[test]
    fn token_counter_matches_m0_known_tokenizations() {
        let cases: &[(&str, usize)] = &[
            ("The lamp room sits at the top of the tower, above the watch room and below the ventilator ball. It houses a second-order Fresnel lens, ground in Paris in 1891 by the firm of Barbier, which concentrates the light into four flash panels. The keeper climbs the one hundred and twelve iron stairs at dusk to light the lamp and again at dawn to extinguish it.", 92),
            ("pub fn chunk(content: &str, ctype: ContentType, max_tokens: usize) -> Vec<Chunk> {\n    let raw = match ctype {\n        ContentType::Markdown => chunk_markdown(content, max_tokens),\n        ContentType::Code => chunk_code(content, max_tokens),\n    };\n    raw.into_iter().enumerate().map(|(index, (breadcrumb, text))| Chunk { index, breadcrumb, text }).collect()\n}", 123),
            ("{\"brain\":\"plan/route\",\"sql\":\"SELECT id, title, status FROM items WHERE status = ?1 ORDER BY updated_at DESC\",\"params\":[\"open\"]}", 54),
            ("{\"columns\":[\"id\",\"title\",\"status\"],\"rows\":[[1,\"implement the exporter\",\"open\"],[2,\"wire the staging deploy\",\"in_progress\"],[3,\"rotate the bearer token\",\"blocked\"]],\"truncated\":false}", 87),
            ("向量检索系统必须在查询时返回最相关的文档片段，而不是仅仅依赖关键词匹配。分块策略会影响召回率和排序质量，因此需要用冻结的评测集来衡量每一次改动。", 51),
            ("検索システムはクエリに対して最も関連性の高いチャンクを返す必要があります。トークン数の見積もりが不正確だと、予算内に収まるはずの結果が切り捨てられてしまいます。", 43),
            ("See https://huggingface.co/BAAI/bge-m3/resolve/main/tokenizer.json and https://github.com/czakian/braind/blob/main/crates/brain-search/src/envelope.rs#L158-L180 for the pinned tokenizer and the cost function.", 81),
        ];
        for (text, real) in cases {
            let n = TokenCounter::count(text);
            assert!(
                n >= *real,
                "under-counts real={real}: got {n} for {text:.40}"
            );
            assert!(
                n as f64 <= *real as f64 * 1.35,
                "over-counts real={real}: got {n}"
            );
            // Monotonic in input length within the same content.
            let doubled = format!("{text} {text}");
            assert!(TokenCounter::count(&doubled) >= n);
            assert!(TokenCounter::count("") == 0);
        }
        // JSON/CJK never under-count the old estimate by the M0 p95 bound.
        let json = "{\"a\":1}";
        assert!(
            TokenCounter::count_as(json, ContentClass::Json) as f64
                >= est_tokens(json) as f64 * 1.89
        );
        let cjk = "向量检索系统";
        assert!(
            TokenCounter::count_as(cjk, ContentClass::Cjk) as f64 >= est_tokens(cjk) as f64 * 2.83
        );
        // Legacy mode is byte-for-byte est_tokens.
        assert_eq!(TokenCounter::count_legacy(cjk), est_tokens(cjk));
        assert_eq!(TokenCounter::count_legacy(json), est_tokens(json));
        // Empty / shadowed-only style negatives: whitespace only.
        assert!(TokenCounter::count("   ") >= 1);
    }

    #[test]
    fn token_counter_is_monotonic_under_any_append() {
        let base = "向".repeat(10) + &"a".repeat(20) + &".".repeat(20) + " code :: let x";
        let mut prev = 0;
        let mut cur = String::new();
        for ch in base.chars().chain("a向。: /{}fn ".chars()) {
            cur.push(ch);
            let n = TokenCounter::count(&cur);
            assert!(n >= prev, "count dropped {prev} -> {n} at {cur:?}");
            prev = n;
            for class in [
                ContentClass::Prose,
                ContentClass::Json,
                ContentClass::Cjk,
                ContentClass::Code,
            ] {
                let m = TokenCounter::count_as(&cur, class);
                assert!(m >= 1);
            }
        }
        // Fixed-class monotonicity on the reviewer's bucket example.
        let mut prev = 0;
        for cur in ["向向向向a", "向向向向aa", "向向向向aaa", "向向向向aaaa"] {
            let n = TokenCounter::count_as(cur, ContentClass::Prose);
            assert!(n >= prev, "count_as dropped {prev} -> {n}");
            prev = n;
        }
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
