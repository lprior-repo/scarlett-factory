//! Token-limit truncation of reminder contents, mirroring the dist's `truncateToTokenLimit`.
//! Offsets are measured in UTF-16 units to match the JavaScript source.

use super::estimate::estimate_tokens;
use crate::js_string::{js_trim_end, utf16_len};

/// Cuts `content` near `max_tokens` estimated tokens, preferring the last newline before the cut.
/// A cut that would split a surrogate pair stops before the character, unlike the dist, which
/// keeps the lone high surrogate.
pub fn truncate_to_token_limit(content: &str, max_tokens: usize) -> String {
    let estimated = estimate_tokens(content);
    if estimated <= max_tokens {
        return content.to_owned();
    }
    let slice_end = utf16_len(content).min((max_tokens * 4).max(1));

    let mut units = 0usize;
    let mut prefix_end = 0usize;
    let mut newline: Option<(usize, usize)> = None;
    for (byte, ch) in content.char_indices() {
        if units > slice_end {
            break;
        }
        let width = ch.len_utf16();
        if ch == '\n' {
            newline = Some((units, byte));
        }
        if units + width <= slice_end {
            prefix_end = byte + ch.len_utf8();
        }
        units += width;
    }
    let cut = match newline {
        Some((index, byte)) if index > 0 => byte,
        _ => prefix_end,
    };
    let kept = js_trim_end(&content[..cut]);
    format!(
        "{kept}\n\n[truncated \u{2014} showing first ~{} of ~{} estimated tokens]",
        estimate_tokens(kept),
        estimated
    )
}
