use std::borrow::Cow;

use crate::memory::om::message::stringify_tool_result;
use crate::memory::om::tokens::estimate_token_count;
use serde_json::Value;

use super::js_text::{safe_slice_units, utf16_len};

const DEFAULT_TOOL_RESULT_TOKENS: u64 = 5_000;
const PREFIX_CHUNK_MIN_LENGTH: usize = 256;

fn token_count(text: &str) -> i64 {
    wrapping_i64(estimate_token_count(text))
}

fn wrapping_i64(value: u64) -> i64 {
    match i64::try_from(value) {
        Ok(value) => value,
        Err(_) => match i64::try_from(value - (1_u64 << 63)) {
            Ok(value) => value.wrapping_add(i64::MIN),
            Err(_) => i64::MIN,
        },
    }
}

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

struct PrefixCounter<'a> {
    text: &'a str,
    cuts: Vec<usize>,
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
                if let Some(chunk) = text.get(chunk_start..byte) {
                    running += token_count(chunk);
                    cuts.push(byte);
                    tokens_before.push(running);
                    chunk_start = byte;
                    chunk_start_units = units;
                }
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

    fn count(&self, end: usize, suffix: &str) -> i64 {
        let Some((&cut, &before)) = self
            .cuts
            .iter()
            .zip(&self.tokens_before)
            .rev()
            .find(|(cut, _)| *cut <= end)
        else {
            return 0;
        };
        let Some(rest) = self.text.get(cut..end) else {
            return before;
        };
        let tail = format!("{rest}{suffix}");
        before + token_count(&tail)
    }
}

pub fn truncate_string_by_tokens(text: &str, max_tokens: u64) -> Cow<'_, str> {
    if text.is_empty() || max_tokens == 0 {
        return Cow::Borrowed("");
    }
    let counter = PrefixCounter::new(text);
    let max_tokens = wrapping_i64(max_tokens);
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
    let (mut low, mut high) = (0usize, utf16_len(text));
    let mut best = candidate(0);
    for _ in 0..=usize::BITS {
        if low > high {
            break;
        }
        let mid = low + (high - low) / 2;
        let next = candidate(mid);
        if next.2 <= max_tokens {
            best = next;
            match mid.checked_add(1) {
                Some(next_low) => low = next_low,
                None => break,
            }
        } else {
            match mid.checked_sub(1) {
                Some(next_high) => high = next_high,
                None => break,
            }
        }
    }
    let (visible_end, suffix, _) = best;
    match text.get(..visible_end) {
        Some(visible) => Cow::Owned(format!("{visible}{suffix}")),
        None => Cow::Borrowed(text),
    }
}

pub fn format_tool_result_for_observer(value: &Value, max_tokens: Option<u64>) -> String {
    let text = stringify_tool_result(value);
    let max_tokens = match max_tokens {
        Some(max_tokens) => max_tokens,
        None => DEFAULT_TOOL_RESULT_TOKENS,
    };
    truncate_string_by_tokens(&text, max_tokens).into_owned()
}

pub use crate::memory::om::message::tool_error_text_to_string;
