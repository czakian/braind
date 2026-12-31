//! Write-time fragmentation (PLAN 2.8, docs/research/fragmentation.md):
//! recursive structure-aware splitting with ZERO overlap, each chunk carrying
//! its index and heading breadcrumb (§3.2). Code splits at item boundaries.
//! Everything sits behind [`chunk`] so the M2 eval can overturn any of it.
//!
//! Two properties hold for every input. A chunk's text is a slice of the
//! source exactly as written: chunks follow source order, do not overlap, and
//! only whitespace falls between them. A chunk prices at no more than
//! `max_tokens` under [`TokenCounter::count`]: a unit that is too large on its
//! own is split between sentences, then lines, then at whitespace, and at
//! last on a `char` boundary.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::record::Kind;

/// Default chunk bound per the research findings (~200–300 tokens; zero overlap).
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

/// Split `content` into chunks of at most `max_tokens` (a bound of zero is
/// read as one, the price of any single character).
pub fn chunk(content: &str, ctype: ContentType, max_tokens: usize) -> Vec<Chunk> {
    let max_tokens = max_tokens.max(1);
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

/// The chunks one record body is stored and searched as, shared by every
/// path that chunks a record so that chunk indexes agree between them.
/// `source` bodies, and bodies priced over the chunk bound, go through the
/// Markdown chunker; anything else is one headingless chunk. There is always
/// at least one chunk, so every record can be found by its title and
/// addressed by a chunk pointer.
pub fn chunk_body(body: &str, kind: Kind) -> Vec<Chunk> {
    if kind == Kind::Source || TokenCounter::count(body) > DEFAULT_MAX_TOKENS {
        let chunks = chunk(body, ContentType::Markdown, DEFAULT_MAX_TOKENS);
        if !chunks.is_empty() {
            return chunks;
        }
    }
    vec![Chunk {
        index: 0,
        breadcrumb: String::new(),
        text: body.to_string(),
    }]
}

/// The stored form of a source range: leading blank lines and trailing
/// whitespace dropped, the first line's indentation kept.
fn trim_chunk(s: &str) -> &str {
    let s = s.trim_end();
    let indent_end = s.len() - s.trim_start().len();
    &s[s[..indent_end].rfind('\n').map_or(0, |i| i + 1)..]
}

/// Cuts a unit that is too large into consecutive pieces which concatenate
/// back to it.
type Splitter = fn(&str) -> Vec<&str>;

/// Boundaries inside a Markdown block, coarsest first.
const PROSE_SPLITTERS: &[Splitter] = &[split_sentences, split_lines, split_words];
/// Boundaries inside a code item, which has no sentences.
const CODE_SPLITTERS: &[Splitter] = &[split_lines, split_words];

/// Greedily fills chunks with consecutive source ranges. Because a chunk is
/// always one contiguous range of the source, no text is rewritten or joined.
struct Packer<'a> {
    source: &'a str,
    max_tokens: usize,
    breadcrumb: String,
    /// Source range of the chunk being filled.
    pending: Option<Range<usize>>,
    /// The pending range holds nothing but its section's heading line.
    heading_only: bool,
    /// Finished chunks as `(breadcrumb, text)`.
    out: Vec<(String, &'a str)>,
}

impl<'a> Packer<'a> {
    fn new(source: &'a str, max_tokens: usize) -> Self {
        Self {
            source,
            max_tokens,
            breadcrumb: String::new(),
            pending: None,
            heading_only: false,
            out: Vec::new(),
        }
    }

    fn fits(&self, range: Range<usize>) -> bool {
        let text = trim_chunk(&self.source[range]);
        // Every char prices above a quarter token, so a longer text cannot
        // fit; rejecting it here keeps each test proportional to the bound.
        text.chars()
            .nth(self.max_tokens.saturating_mul(4))
            .is_none()
            && TokenCounter::count(text) <= self.max_tokens
    }

    /// Whether the pending chunk can grow through `end` within the bound.
    fn joins(&self, end: usize) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| self.fits(pending.start..end))
    }

    fn flush(&mut self) {
        if let Some(range) = self.pending.take() {
            let text = trim_chunk(&self.source[range]);
            if !text.is_empty() {
                self.out.push((self.breadcrumb.clone(), text));
            }
        }
        self.heading_only = false;
    }

    /// Grow the pending chunk through `end` if the result stays in bounds.
    /// `from` is where the chunk starts when nothing is pending.
    fn extend(&mut self, from: usize, end: usize) -> bool {
        let start = self.pending.as_ref().map_or(from, |p| p.start);
        let fits = self.fits(start..end);
        if fits {
            self.pending = Some(start..end);
            self.heading_only = false;
        }
        fits
    }

    /// Place the next source range: beside the pending text when it fits, in
    /// a new chunk when it fits alone, otherwise in pieces cut at the next
    /// finer boundary.
    fn add(&mut self, unit: Range<usize>, splitters: &[Splitter]) {
        // A chunk is a range, so it takes in the whitespace between its units
        // without being handed it.
        let blank = self.source[unit.clone()].trim_start().is_empty();
        if blank || self.extend(unit.start, unit.end) {
            return;
        }
        let fits_alone = self.fits(unit.clone());
        // Break before this unit, unless it must be split anyway and breaking
        // would leave a heading apart from the start of its body.
        if fits_alone || !self.heading_only {
            self.flush();
        }
        if fits_alone {
            self.pending = Some(unit);
            return;
        }
        let Some((split, finer)) = splitters.split_first() else {
            return self.cut(unit);
        };
        let mut start = unit.start;
        for piece in split(&self.source[unit]) {
            self.add(start..start + piece.len(), finer);
            start += piece.len();
        }
    }

    /// Place a range with no usable boundary by cutting between characters.
    fn cut(&mut self, unit: Range<usize>) {
        let source = self.source;
        let mut pos = unit.start;
        while !self.extend(pos, unit.end) {
            let start = self.pending.as_ref().map_or(pos, |p| p.start);
            let ends: Vec<usize> = source[pos..unit.end]
                .char_indices()
                .map(|(i, c)| pos + i + c.len_utf8())
                .take(self.max_tokens.saturating_mul(4))
                .collect();
            // The price never falls as a text grows, so the ends that fit
            // form a prefix.
            let fitting = ends.partition_point(|&end| self.fits(start..end));
            if let Some(&end) = ends[..fitting].last() {
                self.pending = Some(start..end);
                pos = end;
            }
            // With nothing pending a single char always fits, so either `pos`
            // advanced or the flush makes room for it to.
            self.flush();
        }
    }

    fn finish(mut self) -> Vec<(String, &'a str)> {
        self.flush();
        self.out
    }
}

/// Markdown: walk the heading tree keeping a breadcrumb; greedily pack
/// blocks under each heading into chunks up to `max_tokens`. A heading line
/// opens the first chunk of its section; the heading of a section with no
/// body joins the section after it. No overlap.
fn chunk_markdown(content: &str, max_tokens: usize) -> Vec<(String, String)> {
    let mut packer = Packer::new(content, max_tokens);
    // breadcrumb stack: (level, title)
    let mut crumbs: Vec<(usize, &str)> = Vec::new();
    for block in split_blocks(content) {
        if let Some((level, title)) = block.heading {
            // New heading: close the running chunk, adjust the breadcrumb.
            // A chunk holding nothing but headings stays open, so an empty
            // section's heading opens the chunk of the section that follows
            // instead of standing alone with nothing to retrieve.
            if !(packer.heading_only && packer.joins(block.range.end)) {
                packer.flush();
            }
            crumbs.retain(|(l, _)| *l < level);
            crumbs.push((level, title));
            packer.breadcrumb = crumbs
                .iter()
                .map(|(_, t)| *t)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" › ");
            packer.add(block.range, PROSE_SPLITTERS);
            packer.heading_only = true;
        } else {
            packer.add(block.range, PROSE_SPLITTERS);
        }
    }
    packer
        .finish()
        .into_iter()
        .map(|(breadcrumb, text)| (breadcrumb, text.to_string()))
        .collect()
}

/// A run of lines that stays together when it fits in one chunk.
struct Block<'a> {
    range: Range<usize>,
    /// Level and title when the block is a heading line.
    heading: Option<(usize, &'a str)>,
}

/// Level and title of an ATX heading line: one to six `#` followed by a
/// space, a tab or the end of the line.
fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let rest = line.trim_start_matches('#');
    let level = line.len() - rest.len();
    let separated = rest.is_empty() || rest.starts_with([' ', '\t', '\r', '\n']);
    ((1..=6).contains(&level) && separated).then(|| (level, rest.trim()))
}

/// Track the open code fence (its character and length) across `line`. A
/// fence closes on a bare run of the same character at least as long.
fn update_fence(fence: &mut Option<(char, usize)>, line: &str) {
    let line = line.trim_start();
    let Some(marker @ ('`' | '~')) = line.chars().next() else {
        return;
    };
    let rest = line.trim_start_matches(marker);
    let run = line.len() - rest.len();
    match *fence {
        // A backtick in the info string makes the run inline code.
        None if run >= 3 && !(marker == '`' && rest.contains('`')) => *fence = Some((marker, run)),
        Some((open, len)) if marker == open && run >= len && rest.trim().is_empty() => {
            *fence = None
        }
        _ => {}
    }
}

/// Split at blank lines, heading lines and fence edges; blank lines and `#`
/// lines inside a fence belong to the fence.
fn split_blocks(content: &str) -> Vec<Block<'_>> {
    let text = |range| Block {
        range,
        heading: None,
    };
    let mut blocks = Vec::new();
    // Start of the block being read.
    let mut open: Option<usize> = None;
    let mut fence = None;
    let mut end = 0;
    for line in content.split_inclusive('\n') {
        let start = end;
        end += line.len();
        let was_fenced = fence.is_some();
        update_fence(&mut fence, line);
        let heading = if was_fenced { None } else { atx_heading(line) };
        let blank = !was_fenced && line.trim().is_empty();
        let opens_fence = !was_fenced && fence.is_some();
        if blank || opens_fence || heading.is_some() {
            blocks.extend(open.take().map(|s| text(s..start)));
        }
        if heading.is_some() {
            blocks.push(Block {
                range: start..end,
                heading,
            });
        } else if !blank {
            let s = *open.get_or_insert(start);
            if was_fenced && fence.is_none() {
                blocks.push(text(s..end));
                open = None;
            }
        }
    }
    blocks.extend(open.map(|s| text(s..end)));
    blocks
}

fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Words, each with the whole whitespace run that follows it; indentation
/// stays with the first word.
fn split_words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    let mut spaced = false;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            spaced = in_word;
        } else {
            if spaced {
                out.push(&text[start..i]);
                start = i;
                spaced = false;
            }
            in_word = true;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Sentences with their trailing whitespace. An ASCII terminator ends a
/// sentence only before whitespace or the end of the text, so dotted tokens
/// (`v1.2.3`, `./install.sh`) stay whole. A full-width terminator (`。！？`)
/// ends one wherever it stands, because the scripts that use it put no space
/// between sentences; closing quotes and brackets after it stay with it.
/// Indentation after a line break stays with the line it indents.
fn split_sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let wide = matches!(c, '。' | '！' | '？');
        if !wide && !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let mut after = i + c.len_utf8();
        if wide {
            while let Some(&(j, q)) = chars.peek() {
                if !matches!(
                    q,
                    '。' | '！' | '？' | '」' | '』' | '）' | '】' | '》' | '〉' | '”' | '’'
                ) {
                    break;
                }
                after = j + q.len_utf8();
                chars.next();
            }
        }
        let rest = &text[after..];
        let space = rest.len() - rest.trim_start().len();
        if space == 0 && !rest.is_empty() && !wide {
            continue;
        }
        let end = after + rest[..space].rfind('\n').map_or(space, |n| n + 1);
        out.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        out.push(&text[start..]);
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
    let is_item = |s: &str| ITEM_STARTS.iter().any(|p| s.starts_with(p));

    let mut items: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for line in content.split_inclusive('\n') {
        if is_item(line) && end > start {
            items.push(start..end);
            start = end;
        }
        end += line.len();
    }
    if end > start {
        items.push(start..end);
    }

    let mut packer = Packer::new(content, max_tokens);
    for item in &items {
        packer.add(item.clone(), CODE_SPLITTERS);
    }
    let sig = |s: &str| s.lines().next().unwrap_or("").trim().to_string();
    packer
        .finish()
        .into_iter()
        .map(|(_, text)| {
            // Chunk texts are slices of `content`, so their offsets locate
            // the items they cover. A preamble (use/mod-level statements)
            // only names the chunk when no item does.
            let from = text.as_ptr() as usize - content.as_ptr() as usize;
            let to = from + text.len();
            let crumb = items
                .iter()
                .filter(|i| i.start < to && i.end > from)
                .map(|i| &content[i.clone()])
                .find(|i| is_item(i))
                .map_or_else(|| sig(text), sig);
            (crumb, text.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_record_chunk_stays_within_the_chunk_bound() {
        // Under 300 estimated tokens, well over 300 priced ones.
        let cjk = "## 冷却\n\n风扇在七十度时加速运转。\n\n".repeat(40);
        assert!(est_tokens(&cjk) <= DEFAULT_MAX_TOKENS);
        for kind in [Kind::Fact, Kind::Source] {
            for c in chunk_body(&cjk, kind) {
                assert!(
                    TokenCounter::count(&c.text) <= DEFAULT_MAX_TOKENS,
                    "{kind:?} chunk {} prices at {}",
                    c.index,
                    TokenCounter::count(&c.text)
                );
            }
        }
    }

    #[test]
    fn a_short_record_body_is_one_chunk_with_its_headings() {
        let body = "## Cause\n\nfirst words\n\n## Fix\n\nsecond words";
        let chunks = chunk_body(body, Kind::Insight);
        assert_eq!(chunks.len(), 1, "{chunks:?}");
        assert_eq!(chunks[0].text, body);
        assert!(chunk_body(body, Kind::Source).len() > 1);
        // An empty body still has its one chunk.
        assert_eq!(chunk_body("", Kind::Source).len(), 1);
    }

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

    /// Every chunk is a slice of the source, the chunks follow source order
    /// without overlap, and only whitespace falls between them.
    fn assert_partitions(source: &str, chunks: &[Chunk]) {
        let mut cursor = 0;
        for c in chunks {
            let at = source[cursor..].find(&c.text).unwrap_or_else(|| {
                panic!(
                    "chunk {} is not the next slice of the source: {:?}",
                    c.index, c.text
                )
            });
            let gap = &source[cursor..cursor + at];
            assert!(
                gap.trim().is_empty(),
                "text lost before chunk {}: {gap:?}",
                c.index
            );
            cursor += at + c.text.len();
        }
        let tail = &source[cursor..];
        assert!(
            tail.trim().is_empty(),
            "text lost after the last chunk: {tail:?}"
        );
    }

    fn assert_bounded(chunks: &[Chunk], max_tokens: usize) {
        for c in chunks {
            let n = TokenCounter::count(&c.text);
            assert!(
                n <= max_tokens,
                "chunk {} prices at {n} > {max_tokens}",
                c.index
            );
        }
    }

    #[test]
    fn sentence_packing_keeps_dotted_tokens_verbatim() {
        let line = "Run ./install.sh at v1.2.3 then read crates/a/b.rs for 0.5 of it";
        let doc = format!("# T\n\n{}", format!("{line}\n").repeat(40));
        let chunks = chunk(&doc, ContentType::Markdown, 300);
        assert!(
            chunks.len() > 1,
            "the paragraph must be long enough to split"
        );
        assert!(chunks.iter().any(|c| c.text.contains(line)), "{chunks:#?}");
        for c in &chunks {
            assert!(
                !c.text.contains(". /") && !c.text.contains("v1. "),
                "{}",
                c.text
            );
        }
        assert_partitions(&doc, &chunks);
    }

    #[test]
    fn sentences_end_only_before_whitespace() {
        assert_eq!(
            split_sentences("a.b 0.5? yes!\n  next. end!x."),
            ["a.b 0.5? ", "yes!\n", "  next. ", "end!x."]
        );
        assert_eq!(split_sentences("no terminator"), ["no terminator"]);
        assert!(split_sentences("").is_empty());
    }

    fn varied_corpus() -> Vec<String> {
        let parts = [
            "# Title\n\n",
            "## Sub section\nBody glued to its heading. It has v1.2.3 and ./a.sh in it!\n\n",
            "Plain prose sentence one. Sentence two? Sentence three!  Double spaced.\n",
            "向量检索系统必须在查询时返回最相关的文档片段。分块策略会影响召回率和排序质量。\n\n",
            "検索システム。 次の文！ 終わり？\n",
            "- bullet one\n- bullet two with `code::path`\n\n1. first\n2. second\n\n",
            "| id | name |\n|----|------|\n| 1 | alpha.beta |\n| 2 | gamma |\n\n",
            "```rust\nfn x() {}\n\n# not a heading. Still code.\n    indented();\n```\n",
            "~~~\n## inside a fence\n~~~\n\n",
            "    indented block line\n        deeper line\n\n",
            "Windows line\r\nSecond line.\r\n\r\nThird.\r\n",
            "\n\n\n",
            "#hashtag and #!/bin/sh\n#include <x>\n",
            "{\"k\":[1,2,3],\"u\":\"https://example.com/a.b?c=d\"}\n\n",
            "- nbsp\u{a0}and ideographic\u{3000}space 🦀🦀🦀\n",
        ];
        let long = [
            "word ".repeat(900),
            "unbroken".repeat(300),
            "一二三四五六七八九十".repeat(200),
            "A sentence on a very long line. ".repeat(150),
            format!("```\n{}```\n", "let value = a::b(c.d);\n".repeat(120)),
            " ".repeat(3000),
        ];
        let mut docs: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        docs.extend(long.iter().cloned());
        docs.push(parts.concat());
        // Deterministic mixtures of short and long parts.
        let mut seed = 0x9e37_79b9_u64;
        let mut pick = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        for _ in 0..40 {
            let mut doc = String::new();
            for _ in 0..pick(8) + 1 {
                match pick(4) {
                    0 => doc.push_str(&long[pick(long.len())]),
                    _ => doc.push_str(parts[pick(parts.len())]),
                }
            }
            docs.push(doc);
        }
        docs
    }

    #[test]
    fn chunks_partition_the_source_and_respect_the_bound() {
        for doc in varied_corpus() {
            for ctype in [ContentType::Markdown, ContentType::Code] {
                for max_tokens in [1, 7, 40, 300] {
                    let chunks = chunk(&doc, ctype, max_tokens);
                    assert_partitions(&doc, &chunks);
                    assert_bounded(&chunks, max_tokens);
                    for (i, c) in chunks.iter().enumerate() {
                        assert_eq!(c.index, i);
                        assert!(!c.text.trim().is_empty());
                    }
                }
            }
        }
    }

    fn assert_bounded_and_complete(doc: &str) {
        let chunks = chunk(doc, ContentType::Markdown, DEFAULT_MAX_TOKENS);
        assert!(chunks.len() > 1, "expected a split, got {}", chunks.len());
        assert_bounded(&chunks, DEFAULT_MAX_TOKENS);
        assert_partitions(doc, &chunks);
    }

    #[test]
    fn body_glued_to_its_heading_is_bounded() {
        let body = "alpha beta gamma. ".repeat(400);
        assert!(body.len() > 7000);
        assert_bounded_and_complete(&format!("# H\n{body}"));
    }

    #[test]
    fn oversized_fence_is_bounded() {
        let fence: String = (0..3000).map(|i| format!("let v{i} = {i};\n")).collect();
        assert_bounded_and_complete(&format!("# H\n\n```rust\n{fence}```\n"));
    }

    #[test]
    fn large_table_is_bounded_and_splits_between_rows() {
        let rows: String = (0..500).map(|i| format!("| {i} | item {i} |\n")).collect();
        let doc = format!("| id | name |\n|---|---|\n{rows}");
        assert_bounded_and_complete(&doc);
        for c in chunk(&doc, ContentType::Markdown, DEFAULT_MAX_TOKENS) {
            assert!(
                c.text.starts_with('|') && c.text.ends_with('|'),
                "{}",
                c.text
            );
        }
    }

    #[test]
    fn text_without_any_boundary_is_cut_within_the_bound() {
        assert_bounded_and_complete(&"x".repeat(20_000));
        assert_bounded_and_complete(&"検".repeat(5_000));
        // A heading keeps the first cut of its body beside it.
        let doc = format!("# H\n{}", "é".repeat(20_000));
        let chunks = chunk(&doc, ContentType::Markdown, DEFAULT_MAX_TOKENS);
        assert!(
            chunks[0].text.starts_with("# H\né"),
            "{:?}",
            &chunks[0].text[..8]
        );
    }

    #[test]
    fn long_whitespace_runs_are_skipped_over() {
        let run = " ".repeat(200_000);
        let blank_lines = "\n".repeat(200_000);
        let doc = format!("alpha{run}beta\n\n```\ngamma\n{blank_lines}delta\n```\n");
        let chunks = chunk(&doc, ContentType::Markdown, DEFAULT_MAX_TOKENS);
        assert_bounded(&chunks, DEFAULT_MAX_TOKENS);
        assert_partitions(&doc, &chunks);
        assert_eq!(split_words("  a  b\n c"), ["  a  ", "b\n ", "c"]);
    }

    #[test]
    fn code_content_is_bounded() {
        let doc = format!("fn big() {{\n{}}}\n", "    step(a.b);\n".repeat(600));
        let chunks = chunk(&doc, ContentType::Code, DEFAULT_MAX_TOKENS);
        assert!(chunks.len() > 1);
        assert_bounded(&chunks, DEFAULT_MAX_TOKENS);
        assert_partitions(&doc, &chunks);
        assert!(
            chunks.iter().all(|c| c.breadcrumb == "fn big() {"),
            "{chunks:#?}"
        );
    }

    #[test]
    fn only_atx_headings_move_the_breadcrumb() {
        for line in [
            "#1234 regressed the drain",
            "#hashtag",
            "#!/bin/sh",
            "#include <x>",
            "#[derive(Debug)]",
            "####### seven",
        ] {
            let doc = format!("# Top\n\n{line}\nsecond line\n");
            let chunks = chunk(&doc, ContentType::Markdown, 300);
            assert!(
                chunks.iter().all(|c| c.breadcrumb == "Top"),
                "{line:?} read as a heading: {chunks:#?}"
            );
            assert!(chunks.iter().any(|c| c.text.contains(line)), "{chunks:#?}");
        }
        for line in ["# A", "###### A", "##\tA", "## A\r"] {
            let chunks = chunk(&format!("{line}\nbody\n"), ContentType::Markdown, 300);
            assert_eq!(chunks[0].breadcrumb, "A", "{line:?}");
        }
    }

    #[test]
    fn headings_inside_fences_are_text() {
        for doc in [
            "# Top\n\n```sh\n# comment\n\n# another\n```\n",
            "# Top\n\n~~~\n# comment\n~~~\n",
            "# Top\n\n````md\n```\n# comment\n```\n````\n",
        ] {
            let chunks = chunk(doc, ContentType::Markdown, 300);
            assert!(chunks.iter().all(|c| c.breadcrumb == "Top"), "{chunks:#?}");
        }
    }

    #[test]
    fn heading_lines_stay_in_the_text() {
        let chunks = chunk(
            "## Mercury bath maintenance\n\nTop it up weekly.\n",
            ContentType::Markdown,
            300,
        );
        assert_eq!(chunks.len(), 1);
        assert_eq!(
            chunks[0].text,
            "## Mercury bath maintenance\n\nTop it up weekly."
        );
        assert_eq!(chunks[0].breadcrumb, "Mercury bath maintenance");

        // A heading directly after a paragraph opens its own section.
        let chunks = chunk("intro\n## Next\nbody\n", ContentType::Markdown, 300);
        let got: Vec<_> = chunks
            .iter()
            .map(|c| (c.breadcrumb.as_str(), c.text.as_str()))
            .collect();
        assert_eq!(got, [("", "intro"), ("Next", "## Next\nbody")]);
    }

    #[test]
    fn a_heading_without_body_yields_a_chunk() {
        let chunks = chunk("# A\n\n## B\n\n## C\n", ContentType::Markdown, 300);
        let got: Vec<_> = chunks
            .iter()
            .map(|c| (c.breadcrumb.as_str(), c.text.as_str()))
            .collect();
        assert_eq!(got, [("A › C", "# A\n\n## B\n\n## C")]);
    }

    #[test]
    fn an_empty_section_heading_opens_the_next_section() {
        let chunks = chunk(
            "# Guide\n\n## Install\n\nRun the installer.\n\n## Empty\n\n## Use\n\nStart it.\n",
            ContentType::Markdown,
            300,
        );
        let got: Vec<_> = chunks
            .iter()
            .map(|c| (c.breadcrumb.as_str(), c.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "Guide › Install",
                    "# Guide\n\n## Install\n\nRun the installer."
                ),
                ("Guide › Use", "## Empty\n\n## Use\n\nStart it."),
            ]
        );
    }

    #[test]
    fn a_run_of_empty_sections_over_the_bound_keeps_its_own_breadcrumbs() {
        let headings: String = (0..40)
            .map(|i| format!("## section number {i} of the index\n\n"))
            .collect();
        let text = format!("{headings}## last\n\nbody\n");
        let chunks = chunk(&text, ContentType::Markdown, 100);
        assert!(chunks.len() > 2);
        for c in &chunks {
            assert!(TokenCounter::count(&c.text) <= 100);
            // A chunk is filed under the last heading it holds.
            let last = c
                .text
                .lines()
                .filter_map(|l| l.strip_prefix("## "))
                .last()
                .unwrap();
            assert_eq!(c.breadcrumb, last, "{:?}", c.text);
        }
        assert!(chunks.last().unwrap().text.ends_with("## last\n\nbody"));
    }

    #[test]
    fn full_width_terminators_end_sentences_without_whitespace() {
        assert_eq!(
            split_sentences("検索する。次の文！「終わり？」最後。 後"),
            ["検索する。", "次の文！", "「終わり？」", "最後。 ", "後"]
        );
        // Unspaced CJK prose over the bound is cut between sentences, not
        // inside one.
        let sentence = "向量检索系统必须在查询时返回最相关的文档片段。";
        let text = sentence.repeat(40);
        let chunks = chunk(&text, ContentType::Markdown, 100);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(TokenCounter::count(&c.text) <= 100);
            assert!(
                c.text.ends_with('。'),
                "cut inside a sentence: {:?}",
                c.text
            );
            assert!(
                c.text.starts_with("向量"),
                "cut inside a sentence: {:?}",
                c.text
            );
        }
    }
}
