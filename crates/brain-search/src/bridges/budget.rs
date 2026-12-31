//! The budget arithmetic the follow views share (DESIGN-v1 §8.5): a
//! response states what it costs, and what does not fit is cut at a point
//! the reader can continue from.

use brain_core::chunk::{ContentClass, TokenCounter};
use brain_store::knowledge::ChunkText;
use serde_json::{json, Value};

/// Page budget for a follow that names none.
pub(crate) const DEFAULT_FOLLOW_BUDGET: usize = 2048;

/// The shortest cut a row's long fields are reduced to before whole list
/// entries are left out, so that every page of a long field advances.
const MIN_FIELD_CHARS: usize = 64;

/// Structured values are priced as JSON, as envelopes price them.
pub(crate) fn json_cost(value: &Value) -> usize {
    TokenCounter::count_accounted_as(&value.to_string(), ContentClass::Json)
}

/// The leading entries whose summed cost fits `room`, and that sum. With
/// `progress` the first entry is taken whatever it costs, so that paging
/// always advances.
pub(crate) fn fit<T>(
    entries: &[T],
    room: usize,
    progress: bool,
    cost: impl Fn(&T) -> usize,
) -> (&[T], usize) {
    let mut spent = 0usize;
    let mut kept = 0usize;
    for entry in entries {
        let next = spent + cost(entry);
        if next > room && !(progress && kept == 0) {
            break;
        }
        spent = next;
        kept += 1;
    }
    (&entries[..kept], spent)
}

/// The longest prefix of `text` that costs at most `room` tokens.
pub(crate) fn prefix_within(text: &str, room: usize) -> &str {
    if TokenCounter::count_accounted(text) <= room {
        return text;
    }
    // The count never falls as text is appended, so the boundaries that
    // fit are a leading run.
    let ends: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let fitting = ends.partition_point(|&end| TokenCounter::count_accounted(&text[..end]) <= room);
    match fitting {
        0 => "",
        n => &text[..ends[n - 1]],
    }
}

/// How many leading chunks lie wholly inside `prefix`, a prefix of the
/// body they were cut from: where reading in chunks resumes without
/// skipping text. Chunks hold the body's text in order, without its
/// heading lines and with whitespace rearranged, so the two are compared by
/// non-whitespace characters. Every `#` line is discounted, which can only
/// make the answer smaller.
pub(crate) fn chunks_within(prefix: &str, chunks: &[ChunkText]) -> usize {
    let significant = |s: &str| s.chars().filter(|c| !c.is_whitespace()).count();
    let shown: usize = prefix
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(significant)
        .sum();
    let mut used = 0usize;
    chunks
        .iter()
        .take_while(|c| {
            used += significant(&c.text);
            used <= shown
        })
        .count()
}

/// A JSON pointer segment (RFC 6901).
fn segment(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Every string and array under `value` with its length, by JSON pointer.
/// The top-level `ref` is the response's own address and is never cut.
fn measure(
    value: &Value,
    path: &str,
    strings: &mut Vec<(String, usize)>,
    arrays: &mut Vec<(String, usize)>,
) {
    match value {
        Value::String(s) => strings.push((path.to_string(), s.chars().count())),
        Value::Array(entries) => {
            arrays.push((path.to_string(), entries.len()));
            for (i, entry) in entries.iter().enumerate() {
                measure(entry, &format!("{path}/{i}"), strings, arrays);
            }
        }
        Value::Object(map) => {
            for (key, entry) in map {
                if path.is_empty() && key == "ref" {
                    continue;
                }
                measure(entry, &format!("{path}/{}", segment(key)), strings, arrays);
            }
        }
        _ => {}
    }
}

/// Cut every string to `chars` characters and every array to `entries`.
fn shorten(value: &mut Value, chars: usize, entries: usize, top: bool) {
    match value {
        Value::String(s) => {
            if let Some((end, _)) = s.char_indices().nth(chars) {
                s.truncate(end);
            }
        }
        Value::Array(list) => {
            list.truncate(entries);
            for entry in list {
                shorten(entry, chars, entries, false);
            }
        }
        Value::Object(map) => {
            for (key, entry) in map {
                if !(top && key == "ref") {
                    shorten(entry, chars, entries, false);
                }
            }
        }
        _ => {}
    }
}

/// The largest value in `low..=high` that satisfies `fits`, else `low`.
/// `fits` must hold for a leading run of the range.
fn largest(mut low: usize, mut high: usize, fits: impl Fn(usize) -> bool) -> usize {
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if fits(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

/// Bound a structured answer (a row) to `budget`. Over budget, long strings
/// are cut to a common length, then lists are shortened. The longest string
/// outside any list (a description, a body, a document field) is the one
/// that pages: `offset` is the character it resumes at, and `next_offset`
/// the one that follows what was returned.
pub(crate) fn bound_row(row: Value, budget: usize, offset: usize) -> Value {
    let (mut strings, mut arrays) = (Vec::new(), Vec::new());
    measure(&row, "", &mut strings, &mut arrays);
    // The first of the longest, so every page picks the same field.
    let paged = strings
        .iter()
        .rev()
        .filter(|(path, _)| {
            !arrays
                .iter()
                .any(|(list, _)| path.starts_with(&format!("{list}/")))
        })
        .max_by_key(|(_, len)| *len)
        .map(|(path, _)| path.clone());
    let mut whole = row;
    let mut remaining = 0usize;
    if let Some(Value::String(text)) = paged.as_deref().and_then(|p| whole.pointer_mut(p)) {
        *text = text.chars().skip(offset).collect();
        remaining = text.chars().count();
    }
    let longest = strings.iter().map(|(_, len)| *len).max().unwrap_or(0);
    let longest_list = arrays.iter().map(|(_, len)| *len).max().unwrap_or(0);
    let cut = |chars: usize, entries: usize| {
        let mut v = whole.clone();
        shorten(&mut v, chars, entries, true);
        v
    };
    let fits = |chars: usize, entries: usize| json_cost(&cut(chars, entries)) <= budget;
    let (mut chars, mut entries) = (longest, longest_list);
    if !fits(chars, entries) {
        let floor = MIN_FIELD_CHARS.min(longest);
        if fits(floor, entries) {
            chars = largest(floor, longest, |c| fits(c, entries));
        } else {
            chars = floor;
            entries = largest(0, longest_list, |e| fits(chars, e));
        }
    }
    let mut out = cut(chars, entries);
    let cost = json_cost(&out);
    let next_offset = paged
        .as_deref()
        .filter(|p| out.pointer(p).is_some() && chars < remaining)
        .map(|_| offset + chars);
    let clipped: Vec<&str> = strings
        .iter()
        .filter(|(path, len)| {
            *len > chars && Some(path) != paged.as_ref() && out.pointer(path).is_some()
        })
        .map(|(path, _)| path.as_str())
        .collect();
    let omitted: serde_json::Map<String, Value> = arrays
        .iter()
        .filter(|(path, len)| *len > entries && out.pointer(path).is_some())
        .map(|(path, len)| (path.clone(), json!(len - entries)))
        .collect();
    let truncated = next_offset.is_some() || !clipped.is_empty() || !omitted.is_empty();
    let clipped = json!(clipped);
    if let Some(map) = out.as_object_mut() {
        if next_offset.is_some() || offset > 0 {
            map.insert("paged_field".into(), json!(paged));
        }
        map.insert("cost".into(), json!(cost));
        map.insert("truncated".into(), json!(truncated));
        map.insert("next_offset".into(), json!(next_offset));
        if clipped.as_array().is_some_and(|c| !c.is_empty()) {
            map.insert("clipped".into(), clipped);
        }
        if !omitted.is_empty() {
            map.insert("omitted".into(), Value::Object(omitted));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_core::chunk::{chunk, ContentType};

    /// Wherever the body is cut, the prefix plus the chunks from the
    /// continuation on hold every word of the body.
    #[test]
    fn a_cut_body_and_its_continuation_lose_no_text() {
        let mut n = 0;
        let mut para = |sentences: usize| -> String {
            (0..sentences)
                .map(|_| {
                    n += 1;
                    format!("alpha w{n}x ends. ")
                })
                .collect()
        };
        let body = format!(
            "# Title\n\n{}\n\n## Part\nw0x lead line\n\n```\n# w000x not a heading\n\n{}\n```\n\n\
             ### Deep\n\n{}\n",
            para(30),
            para(5),
            para(30)
        );
        let chunks: Vec<ChunkText> = chunk(&body, ContentType::Markdown, 40)
            .into_iter()
            .map(|c| ChunkText {
                chunk_index: c.index as i32,
                breadcrumb: c.breadcrumb,
                text: c.text,
            })
            .collect();
        assert!(chunks.len() > 4, "{}", chunks.len());
        let markers: Vec<&str> = body
            .split_whitespace()
            .filter(|w| w.starts_with('w') && w.ends_with('x'))
            .collect();
        for (end, _) in body.char_indices() {
            let prefix = &body[..end];
            let from = chunks_within(prefix, &chunks);
            for marker in &markers {
                assert!(
                    prefix.contains(marker)
                        || chunks[from..].iter().any(|c| c.text.contains(marker)),
                    "cut at {end} lost {marker} (resuming at chunk {from})"
                );
            }
        }
        // A cut late in the body does not restart from the beginning.
        assert!(chunks_within(&body, &chunks) > chunks.len() / 2);
    }

    #[test]
    fn a_prefix_stays_within_its_room_on_char_boundaries() {
        let text = "short words 向量检索 and then a::path -> more of it. ".repeat(20);
        for room in 0..80 {
            let prefix = prefix_within(&text, room);
            assert!(text.starts_with(prefix));
            assert!(TokenCounter::count_accounted(prefix) <= room);
        }
        assert_eq!(prefix_within(&text, 1_000_000), text);
    }

    #[test]
    fn a_row_over_budget_shortens_lists_and_keeps_its_address() {
        let row = json!({
            "ref": "plan/x:items:1",
            "note": "n".repeat(500),
            "events": (0..40).map(|i| json!({ "actor": "a".repeat(100), "n": i })).collect::<Vec<_>>(),
        });
        let out = bound_row(row, 300, 0);
        assert_eq!(out["ref"], "plan/x:items:1");
        assert_eq!(out["truncated"], true);
        assert!(out["cost"].as_u64().unwrap() <= 300, "{out}");
        let kept = out["events"].as_array().unwrap().len();
        assert_eq!(out["omitted"]["/events"], 40 - kept);
        assert_eq!(out["next_offset"], MIN_FIELD_CHARS);
        assert_eq!(out["paged_field"], "/note");
    }
}
