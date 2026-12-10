//! Length limits for observer text, ported from `@mastra/memory` dist (`maybeTruncate`,
//! `truncateStringByTokens`, `formatToolResultForObserver`, `toolErrorTextToString`).
//! Character limits count UTF-16 code units, as JavaScript does; a limit never splits a pair.

use std::borrow::Cow;

use mastra_memory::om::message::stringify_tool_result;
use mastra_memory::om::tokens::estimate_token_count;
use serde_json::Value;

use super::js_text::{safe_slice_units, utf16_len};

const DEFAULT_TOOL_RESULT_TOKENS: u64 = 5_000;
const PREFIX_CHUNK_MIN_LENGTH: usize = 256;

/// `maybeTruncate`: a missing or zero limit keeps the text whole.
pub fn maybe_truncate(text: &str, max_len: Option<usize>) -> Cow<'_, str> {
    let total = utf16_len(text);
    match max_len {
        Some(max) if max > 0 && total > max => {
            let kept = safe_slice_units(text, max);
            Cow::Owned(format!(
                "{kept}\n... [truncated {} characters]",
                total - utf16_len(kept)
            ))
        }
        _ => Cow::Borrowed(text),
    }
}

/// `createPrefixTokenCounter`: `count(end, suffix)` equals `estimate(text[..end] + suffix)`, but
/// the text is cut once at whitespace that follows an ASCII alphanumeric. Those positions are token
/// boundaries, so each query rescans only the chunk it ends in.
struct PrefixCounter<'a> {
    text: &'a str,
    /// Byte offsets of the cut points, starting at 0.
    cuts: Vec<usize>,
    /// Estimated tokens of `text[..cuts[i]]`.
    tokens_before: Vec<i64>,
}

impl<'a> PrefixCounter<'a> {
    fn new(text: &'a str) -> Self {
        let mut cuts = vec![0];
        let mut tokens_before = vec![0];
        let mut chunk_start = 0;
        let mut chunk_start_units = 0;
        let mut running = 0i64;
        let mut units = 0;
        let mut previous: Option<char> = None;
        for (byte, ch) in text.char_indices() {
            if units - chunk_start_units >= PREFIX_CHUNK_MIN_LENGTH
                && matches!(ch, ' ' | '\n' | '\t' | '\r')
                && previous.is_some_and(|p| p.is_ascii_alphanumeric())
            {
                running += estimate_token_count(&text[chunk_start..byte]) as i64;
                cuts.push(byte);
                tokens_before.push(running);
                chunk_start = byte;
                chunk_start_units = units;
            }
            units += ch.len_utf16();
            previous = Some(ch);
        }
        Self {
            text,
            cuts,
            tokens_before,
        }
    }

    /// `countPrefixTokens(end, suffix)`, with `end` a byte offset on a character boundary.
    fn count(&self, end: usize, suffix: &str) -> i64 {
        let index = self.cuts.partition_point(|&cut| cut <= end) - 1;
        let tail = format!("{}{suffix}", &self.text[self.cuts[index]..end]);
        self.tokens_before[index] + estimate_token_count(&tail) as i64
    }
}

/// `truncateStringByTokens`: the longest prefix whose estimated token count, plus a
/// `[truncated ~N tokens]` marker, fits in `max_tokens`. A zero budget yields nothing.
pub fn truncate_string_by_tokens(text: &str, max_tokens: u64) -> Cow<'_, str> {
    if text.is_empty() || max_tokens == 0 {
        return Cow::Borrowed("");
    }
    let counter = PrefixCounter::new(text);
    let max_tokens = max_tokens as i64;
    let total_tokens = counter.count(text.len(), "");
    if total_tokens <= max_tokens {
        return Cow::Borrowed(text);
    }
    let candidate = |slice_end: usize| {
        let visible = safe_slice_units(text, slice_end);
        let visible_end = visible.len();
        let suffix = format!(
            "\n... [truncated ~{} tokens]",
            total_tokens - counter.count(visible_end, "")
        );
        let tokens = counter.count(visible_end, &suffix);
        (visible_end, suffix, tokens)
    };
    let (mut low, mut high) = (0isize, utf16_len(text) as isize);
    let mut best = candidate(0);
    while low <= high {
        let mid = (low + high) / 2;
        let next = candidate(mid as usize);
        if next.2 <= max_tokens {
            best = next;
            low = mid + 1;
        } else {
            high = mid - 1;
        }
    }
    let (visible_end, suffix, _) = best;
    Cow::Owned(format!("{}{suffix}", &text[..visible_end]))
}

/// `formatToolResultForObserver`: the stringified tool result, cut to `max_tokens` (default 5000).
pub fn format_tool_result_for_observer(value: &Value, max_tokens: Option<u64>) -> String {
    let text = stringify_tool_result(value);
    truncate_string_by_tokens(&text, max_tokens.unwrap_or(DEFAULT_TOOL_RESULT_TOKENS)).into_owned()
}

/// `toolErrorTextToString`: an absent or null error text is empty; anything else is stringified.
pub fn tool_error_text_to_string(error_text: Option<&Value>) -> String {
    match error_text {
        None | Some(Value::Null) => String::new(),
        Some(value) => stringify_tool_result(value),
    }
}
